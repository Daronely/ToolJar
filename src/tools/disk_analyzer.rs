//! Disk Analyzer tool.
//!
//! Answers "which files are the biggest on this machine": a background scan
//! walks a drive or folder (never following symlinks, skipping entries it
//! cannot read) and reports the total size, the largest files with a size bar,
//! the largest sub folders and a breakdown by extension. Clicking a folder
//! drills into it and a breadcrumb navigates back up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use egui::{Color32, Pos2, Rect, RichText, Sense, Ui, Vec2};

use chrono::TimeZone;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util;

const TOP_FILES: usize = 200;
const TOP_BARS: usize = 16;

// ------------------------------------------------------------------ state

struct FileEntry {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
}

struct FolderEntry {
    path: PathBuf,
    size: u64,
    count: u64,
}

struct ExtEntry {
    ext: String,
    size: u64,
    count: u64,
}

struct ScanResult {
    total_size: u64,
    file_count: u64,
    dir_count: u64,
    files: Vec<FileEntry>,
    folders: Vec<FolderEntry>,
    exts: Vec<ExtEntry>,
    cancelled: bool,
}

enum ScanMsg {
    Done(Box<ScanResult>),
    Failed(String),
}

enum DelMsg {
    Done { path: PathBuf, freed: u64, error: Option<String> },
}

#[derive(Default)]
pub struct DiskAnalyzer {
    root: Option<PathBuf>,
    view: Option<PathBuf>,
    result: Option<ScanResult>,
    scanning: bool,
    channel: Option<Channel<ScanMsg>>,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU64>,
    error: Option<String>,
    summary: Option<String>,
    del_channel: Option<Channel<DelMsg>>,
    pending_delete: Option<PathBuf>,
    confirm_open: bool,
    pending_scan: bool,
    drives: Vec<PathBuf>,
    drives_loaded: bool,
}

// ------------------------------------------------------------- background

fn list_drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut out = Vec::new();
        for letter in b'A'..=b'Z' {
            let path = PathBuf::from(format!("{}:\\", letter as char));
            if path.is_dir() {
                out.push(path);
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        let mut out = vec![PathBuf::from("/")];
        if let Some(home) = dirs::home_dir() {
            if home.is_dir() {
                out.push(home);
            }
        }
        out
    }
}

fn scan_folder(
    root: &Path,
    cancel: &AtomicBool,
    progress: &AtomicU64,
    egui: &egui::Context,
) -> ScanResult {
    let mut totals: HashMap<PathBuf, (u64, u64)> = HashMap::new();
    let mut exts: HashMap<String, (u64, u64)> = HashMap::new();
    let mut files: Vec<FileEntry> = Vec::new();
    let mut total_size = 0u64;
    let mut file_count = 0u64;
    let mut dir_count = 0u64;
    let mut cancelled = false;

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        totals.entry(dir.clone()).or_insert((0, 0));
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                cancelled = true;
                break;
            }
            let Ok(file_type) = entry.file_type() else { continue };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                dir_count += 1;
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Ok(metadata) = entry.metadata() else { continue };
            let size = metadata.len();
            file_count += 1;
            total_size = total_size.saturating_add(size);
            let bucket = totals.entry(dir.clone()).or_insert((0, 0));
            bucket.0 = bucket.0.saturating_add(size);
            bucket.1 += 1;

            let ext = util::extension(&path);
            let key = if ext.is_empty() { "(no extension)".to_string() } else { ext };
            let stat = exts.entry(key).or_insert((0, 0));
            stat.0 = stat.0.saturating_add(size);
            stat.1 += 1;

            files.push(FileEntry { path, size, modified: metadata.modified().ok() });
            if files.len() >= TOP_FILES * 2 {
                files.sort_by(|a, b| b.size.cmp(&a.size));
                files.truncate(TOP_FILES);
            }
            progress.store(file_count, Ordering::Relaxed);
            if file_count % 512 == 0 {
                egui.request_repaint();
            }
        }
        if cancelled {
            break;
        }
    }

    // Roll the size of every directory up into its parents, deepest first.
    let mut ordered: Vec<(PathBuf, u64, u64)> = totals
        .iter()
        .map(|(path, (size, count))| (path.clone(), *size, *count))
        .collect();
    ordered.sort_by_key(|(path, _, _)| std::cmp::Reverse(path.components().count()));
    let mut rolled: HashMap<PathBuf, (u64, u64)> = totals.clone();
    for (path, size, count) in ordered.iter() {
        if path == root {
            continue;
        }
        if let Some(parent) = path.parent() {
            if let Some(bucket) = rolled.get_mut(parent) {
                bucket.0 = bucket.0.saturating_add(*size);
                bucket.1 += *count;
            }
        }
    }

    let mut folders: Vec<FolderEntry> = rolled
        .iter()
        .filter(|(path, _)| path.parent() == Some(root) && path.as_path() != root)
        .map(|(path, (size, count))| FolderEntry { path: path.clone(), size: *size, count: *count })
        .collect();
    folders.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    folders.truncate(TOP_BARS);

    files.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    files.truncate(TOP_FILES);

    let mut ext_list: Vec<ExtEntry> = exts
        .into_iter()
        .map(|(ext, (size, count))| ExtEntry { ext, size, count })
        .collect();
    ext_list.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.ext.cmp(&b.ext)));
    ext_list.truncate(TOP_BARS);

    ScanResult {
        total_size,
        file_count,
        dir_count,
        files,
        folders,
        exts: ext_list,
        cancelled,
    }
}

fn format_time(time: Option<SystemTime>) -> String {
    let Some(time) = time else { return "-".to_string() };
    let secs = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    match chrono::Local.timestamp_opt(secs, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => "-".to_string(),
    }
}

fn breadcrumb(root: &Path, view: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![(root.to_string_lossy().to_string(), root.to_path_buf())];
    if let Ok(relative) = view.strip_prefix(root) {
        let mut acc = root.to_path_buf();
        for component in relative.components() {
            acc = acc.join(component.as_os_str());
            out.push((component.as_os_str().to_string_lossy().to_string(), acc.clone()));
        }
    }
    out
}

fn bar_row(ui: &mut Ui, label: &str, value: u64, max: u64, color: Color32, right: &str) -> egui::Response {
    let p = palette();
    let width = ui.available_width().max(120.0);
    let height = 24.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let bar_max = (width - 150.0).max(40.0);
    let fraction = if max == 0 { 0.0 } else { (value as f64 / max as f64).clamp(0.0, 1.0) as f32 };
    let bar = Rect::from_min_size(rect.min, Vec2::new(bar_max * fraction, height));
    let painter = ui.painter();
    painter.rect_filled(rect, theme::rounding(6), p.input);
    if fraction > 0.0 {
        painter.rect_filled(bar, theme::rounding(6), color.gamma_multiply(0.45));
    }
    painter.text(
        Pos2::new(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        util::truncate_middle(label, 46),
        theme::font(12.0, "medium"),
        p.text,
    );
    painter.text(
        Pos2::new(rect.right() - 8.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        right,
        theme::font(12.0, "medium"),
        p.muted,
    );
    response
}

// --------------------------------------------------------------- tool impl

impl DiskAnalyzer {
    fn start_scan(&mut self, egui: &egui::Context) {
        let Some(view) = self.view.clone() else { return };
        let (tx, channel) = Channel::new();
        self.channel = Some(channel);
        self.scanning = true;
        self.error = None;
        self.summary = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.progress = Arc::new(AtomicU64::new(0));
        let cancel = self.cancel.clone();
        let progress = self.progress.clone();
        let ctx = egui.clone();
        std::thread::spawn(move || {
            if !view.is_dir() {
                let _ = tx.send(ScanMsg::Failed(format!("{} is not a folder", view.display())));
                ctx.request_repaint();
                return;
            }
            let result = scan_folder(&view, &cancel, &progress, &ctx);
            let _ = tx.send(ScanMsg::Done(Box::new(result)));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &mut ToolCtx) {
        let msgs: Vec<ScanMsg> = self.channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let finished = self.channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        for msg in msgs {
            match msg {
                ScanMsg::Done(result) => {
                    let result = *result;
                    if result.cancelled {
                        self.summary = Some("The scan was cancelled, the numbers below are partial.".to_string());
                        ctx.toasts.info("Scan cancelled");
                    } else {
                        self.summary = Some(format!(
                            "{} in {} file(s)",
                            util::format_bytes(result.total_size),
                            result.file_count
                        ));
                    }
                    self.result = Some(result);
                }
                ScanMsg::Failed(err) => {
                    self.error = Some(err.clone());
                    ctx.toasts.error(err);
                }
            }
        }
        if finished {
            self.channel = None;
            self.scanning = false;
        }

        let msgs: Vec<DelMsg> = self.del_channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let del_finished = self.del_channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        for msg in msgs {
            match msg {
                DelMsg::Done { path, freed, error } => match error {
                    Some(err) => {
                        self.error = Some(format!("{}: {err}", util::file_name(&path)));
                        ctx.toasts.error(format!("Could not delete {}", util::file_name(&path)));
                    }
                    None => {
                        if let Some(result) = self.result.as_mut() {
                            result.files.retain(|f| f.path != path);
                            result.total_size = result.total_size.saturating_sub(freed);
                            result.file_count = result.file_count.saturating_sub(1);
                        }
                        self.summary = Some(format!("Deleted {}, freed {}", util::file_name(&path), util::format_bytes(freed)));
                        ctx.toasts.success(format!("Freed {}", util::format_bytes(freed)));
                    }
                },
            }
        }
        if del_finished {
            self.del_channel = None;
        }
    }

    fn start_delete(&mut self, path: PathBuf, egui: &egui::Context) {
        let (tx, channel) = Channel::new();
        self.del_channel = Some(channel);
        let ctx = egui.clone();
        std::thread::spawn(move || {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let error = std::fs::remove_file(&path).err().map(|e| e.to_string());
            let freed = if error.is_none() { size } else { 0 };
            let _ = tx.send(DelMsg::Done { path, freed, error });
            ctx.request_repaint();
        });
    }

    fn results_ui(&mut self, ui: &mut Ui) {
        let p = palette();
        let mut drill: Option<PathBuf> = None;
        let mut delete_request: Option<PathBuf> = None;

        if let Some(result) = self.result.as_ref() {
            let max_file = result.files.first().map(|f| f.size).unwrap_or(0);
            let max_folder = result.folders.first().map(|f| f.size).unwrap_or(0);
            let max_ext = result.exts.first().map(|e| e.size).unwrap_or(0);
            let width = ui.available_width();
            let name_w = (width * 0.44).max(140.0);
            let size_w = (width * 0.22).max(90.0);
            let date_w = (width * 0.20).max(100.0);

            // --- totals ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Overview");
                ui.add_space(6.0);
                ui::kv_row(ui, "Total size", &util::format_bytes(result.total_size));
                ui::kv_row(ui, "Files", &result.file_count.to_string());
                ui::kv_row(ui, "Folders", &result.dir_count.to_string());
                if result.cancelled {
                    ui.label(RichText::new("The scan was cancelled, these numbers are partial.").color(p.warning));
                }
            });
            ui.add_space(10.0);

            // --- folders ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Largest folders");
                ui.add_space(6.0);
                if result.folders.is_empty() {
                    ui.label(RichText::new("This folder has no sub folders.").color(p.muted));
                } else {
                    for folder in result.folders.iter() {
                        let label = util::file_name(&folder.path);
                        let right = format!("{}  ({} files)", util::format_bytes(folder.size), folder.count);
                        let response = bar_row(ui, &label, folder.size, max_folder, p.accent, &right);
                        if response.clicked() {
                            drill = Some(folder.path.clone());
                        }
                        response.on_hover_text("Click to open this folder");
                    }
                }
            });
            ui.add_space(10.0);

            // --- extensions ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Space by extension");
                ui.add_space(6.0);
                if result.exts.is_empty() {
                    ui.label(RichText::new("No files were found.").color(p.muted));
                } else {
                    for ext in result.exts.iter() {
                        let right = format!("{}  ({} files)", util::format_bytes(ext.size), ext.count);
                        bar_row(ui, &ext.ext, ext.size, max_ext, p.success, &right);
                    }
                }
            });
            ui.add_space(10.0);

            // --- largest files ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Largest files");
                ui.add_space(6.0);
                if result.files.is_empty() {
                    ui.label(RichText::new("No files were found.").color(p.muted));
                } else {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(name_w, 18.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.label(RichText::new("File").font(theme::font(11.0, "semibold")).color(p.faint));
                            },
                        );
                        ui.allocate_ui_with_layout(
                            Vec2::new(size_w, 18.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.label(RichText::new("Size").font(theme::font(11.0, "semibold")).color(p.faint));
                            },
                        );
                        ui.allocate_ui_with_layout(
                            Vec2::new(date_w, 18.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.label(RichText::new("Modified").font(theme::font(11.0, "semibold")).color(p.faint));
                            },
                        );
                    });
                    ui::soft_separator(ui);
                    for file in result.files.iter() {
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(name_w, 22.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(util::truncate_middle(&file.path.to_string_lossy(), 64))
                                            .font(theme::font(12.0, "medium"))
                                            .color(p.text),
                                    );
                                },
                            );
                            ui.allocate_ui_with_layout(
                                Vec2::new(size_w, 22.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let fraction = if max_file == 0 {
                                        0.0
                                    } else {
                                        (file.size as f64 / max_file as f64).clamp(0.0, 1.0) as f32
                                    };
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(util::format_bytes(file.size))
                                                .font(theme::font(12.0, "medium"))
                                                .color(p.text),
                                        );
                                        ui::progress_bar(ui, fraction, p.accent);
                                    });
                                },
                            );
                            ui.allocate_ui_with_layout(
                                Vec2::new(date_w, 22.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(format_time(file.modified))
                                            .font(theme::font(12.0, "medium"))
                                            .color(p.muted),
                                    );
                                },
                            );
                            if ui::icon_button(ui, "trash", "Delete this file").clicked() {
                                delete_request = Some(file.path.clone());
                            }
                        });
                    }
                }
            });
        }

        if let Some(path) = drill {
            self.view = Some(path);
            self.pending_scan = true;
        }
        if let Some(path) = delete_request {
            self.pending_delete = Some(path);
            self.confirm_open = true;
        }
    }
}

impl Tool for DiskAnalyzer {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "disk-analyzer",
            "Disk Analyzer",
            "Find the largest files and folders on a drive",
            "hard-drive",
            Tab::Files,
        )
        .with_keywords(&["largest files", "disk usage", "space", "heavy files", "who is it"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        if !self.drives_loaded {
            self.drives = list_drives();
            self.drives_loaded = true;
        }
        self.poll(ctx);

        if self.pending_scan {
            self.pending_scan = false;
            self.start_scan(ctx.egui);
        }

        ui::scroll_area(ui, "disk_analyzer", |ui| {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Drive or folder");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Drive").color(p.muted));
                    let current = self
                        .root
                        .as_ref()
                        .map(|r| r.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Select a drive".to_string());
                    let drives = self.drives.clone();
                    let current_root = self.root.clone();
                    let mut picked: Option<PathBuf> = None;
                    egui::ComboBox::from_id_salt("da_drive")
                        .selected_text(util::truncate_middle(&current, 40))
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            for drive in drives.iter() {
                                let label = drive.to_string_lossy().to_string();
                                if ui.selectable_label(current_root.as_ref() == Some(drive), label).clicked() {
                                    picked = Some(drive.clone());
                                }
                            }
                        });
                    if let Some(drive) = picked {
                        self.root = Some(drive.clone());
                        self.view = Some(drive);
                        self.result = None;
                        self.pending_scan = true;
                    }
                    if ui::secondary_button(ui, "Browse").clicked() {
                        let dialog = rfd::FileDialog::new().set_title("Select a folder to analyze");
                        let picked = match self.root.as_ref() {
                            Some(dir) => dialog.set_directory(dir).pick_folder(),
                            None => dialog.pick_folder(),
                        };
                        if let Some(dir) = picked {
                            self.root = Some(dir.clone());
                            self.view = Some(dir);
                            self.result = None;
                            self.pending_scan = true;
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let can_scan = self.view.is_some() && !self.scanning;
                    if action_button(ui, can_scan, "Scan").clicked() {
                        self.start_scan(ctx.egui);
                    }
                    if self.scanning && ui::secondary_button(ui, "Cancel").clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                    if let Some(view) = self.view.clone() {
                        if let Some(root) = self.root.clone() {
                            if view != root && !self.scanning && ui::secondary_button(ui, "Up").clicked() {
                                let parent = view.parent().map(|p| p.to_path_buf()).unwrap_or(root);
                                self.view = Some(parent);
                                self.start_scan(ctx.egui);
                            }
                        }
                    }
                });
                if self.scanning {
                    let files = self.progress.load(Ordering::Relaxed);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("Files scanned: {files}"))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    ui::progress_bar(ui, 0.0, p.accent);
                }
                if let Some(summary) = self.summary.clone() {
                    ui.add_space(6.0);
                    ui.label(RichText::new(summary).color(p.text));
                }
                if let Some(err) = self.error.clone() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).color(p.danger));
                }
            });
            ui.add_space(10.0);

            // --- breadcrumb ---
            if let (Some(root), Some(view)) = (self.root.clone(), self.view.clone()) {
                let crumbs = breadcrumb(&root, &view);
                ui::card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        crate::icons::show(ui, "folder", 15.0, p.accent);
                        let mut target: Option<PathBuf> = None;
                        for (i, (label, path)) in crumbs.iter().enumerate() {
                            if i > 0 {
                                crate::icons::show(ui, "chevron-right", 13.0, p.faint);
                            }
                            let selected = *path == view;
                            if ui
                                .selectable_label(selected, util::truncate_middle(label, 32))
                                .clicked()
                                && !selected
                            {
                                target = Some(path.clone());
                            }
                        }
                        if let Some(path) = target {
                            self.view = Some(path);
                            self.start_scan(ctx.egui);
                        }
                    });
                });
                ui.add_space(10.0);
            }

            if self.result.is_some() {
                self.results_ui(ui);
            } else if !self.scanning {
                ui::card(ui, |ui| {
                    ui::empty_state(
                        ui,
                        "hard-drive",
                        "Nothing scanned yet",
                        "Pick a drive or a folder and press Scan",
                    );
                });
            }
        });

        if self.confirm_open {
            let path = self.pending_delete.clone().unwrap_or_default();
            let name = util::file_name(&path);
            let mut confirm = ui::Confirm::new(
                "Delete file",
                &format!("{name} will be permanently deleted from disk."),
            )
            .with_yes("Delete");
            confirm.open = true;
            confirm.show(ctx.egui, || {
                if let Some(path) = self.pending_delete.take() {
                    self.start_delete(path, ctx.egui);
                }
            });
            self.confirm_open = confirm.open;
        }
    }
}

/// Accent button that can be disabled.
fn action_button(ui: &mut Ui, enabled: bool, label: &str) -> egui::Response {
    let p = palette();
    let text = if enabled { p.on_accent } else { p.faint };
    let fill = if enabled { p.accent } else { p.input };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(text))
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .rounding(theme::rounding(theme::radius())),
    )
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(DiskAnalyzer::default()));
}
