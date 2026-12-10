//! Duplicate Finder tool.
//!
//! Scans a folder on a background thread, groups files by size first and only
//! hashes the candidates with blake3 (in chunks, so large files do not need to
//! fit in memory). Duplicate groups are listed with their size, the wasted
//! space and every path; the user picks which copies to delete and confirms
//! before anything is removed.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use egui::{RichText, Ui};

use chrono::TimeZone;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util;

const MIN_SIZES: [(u64, &str); 6] = [
    (0, "Any size"),
    (1024, "1 KB"),
    (64 * 1024, "64 KB"),
    (1024 * 1024, "1 MB"),
    (16 * 1024 * 1024, "16 MB"),
    (100 * 1024 * 1024, "100 MB"),
];
const MAX_GROUPS: usize = 400;
const HASH_CHUNK: usize = 1024 * 1024;

// ------------------------------------------------------------------ state

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeepMode {
    First,
    Newest,
    Oldest,
}

impl KeepMode {
    fn label(self) -> &'static str {
        match self {
            KeepMode::First => "Keep first",
            KeepMode::Newest => "Keep newest",
            KeepMode::Oldest => "Keep oldest",
        }
    }
}

struct DupFile {
    path: PathBuf,
    size: u64,
    modified: Option<SystemTime>,
    delete: bool,
}

struct DupGroup {
    size: u64,
    hash: String,
    files: Vec<DupFile>,
}

impl DupGroup {
    fn wasted(&self) -> u64 {
        self.size.saturating_mul(self.files.len().saturating_sub(1) as u64)
    }
}

enum ScanMsg {
    Done { groups: Vec<DupGroup>, cancelled: bool },
    Failed(String),
}

enum DelMsg {
    Done { deleted: Vec<PathBuf>, freed: u64, errors: Vec<String> },
}

#[derive(Default)]
pub struct DuplicateFinder {
    folder: Option<PathBuf>,
    min_size: u64,
    ext_filter: String,
    groups: Vec<DupGroup>,
    scanned: u64,
    summary: Option<String>,
    scanning: bool,
    scan_channel: Option<Channel<ScanMsg>>,
    scan_cancel: Arc<AtomicBool>,
    scan_count: Arc<AtomicU64>,
    hash_count: Arc<AtomicU64>,
    hash_total: Arc<AtomicU64>,
    deleting: bool,
    del_channel: Option<Channel<DelMsg>>,
    del_summary: Option<String>,
    confirm_open: bool,
    last_error: Option<String>,
}

// ------------------------------------------------------------- background

fn hash_file(path: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("{e}"))?;
    let mut reader = BufReader::with_capacity(HASH_CHUNK, file);
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let read = reader.read(&mut buf).map_err(|e| format!("{e}"))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

#[allow(clippy::too_many_arguments)]
fn scan_folder(
    root: &Path,
    min_size: u64,
    extensions: &[String],
    cancel: &AtomicBool,
    scanned: &AtomicU64,
    hashed: &AtomicU64,
    total: &AtomicU64,
    egui: &egui::Context,
) -> Result<Vec<DupGroup>, String> {
    // 1. Walk the tree and remember size plus modified time of every file.
    let mut files: Vec<(PathBuf, u64, Option<SystemTime>)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut counter = 0u64;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else { continue };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            if !extensions.is_empty() {
                let ext = util::extension(&path);
                if !extensions.iter().any(|e| e == &ext) {
                    continue;
                }
            }
            let Ok(metadata) = entry.metadata() else { continue };
            let size = metadata.len();
            if size < min_size || size == 0 {
                continue;
            }
            files.push((path, size, metadata.modified().ok()));
            counter += 1;
            scanned.store(counter, Ordering::Relaxed);
            if counter % 256 == 0 {
                egui.request_repaint();
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".to_string());
            }
        }
    }

    // 2. Group by size, only groups with more than one file are candidates.
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, (_, size, _)) in files.iter().enumerate() {
        by_size.entry(*size).or_default().push(index);
    }
    let mut candidates: Vec<usize> = Vec::new();
    for indexes in by_size.values() {
        if indexes.len() > 1 {
            candidates.extend(indexes.iter().copied());
        }
    }
    total.store(candidates.len() as u64, Ordering::Relaxed);
    egui.request_repaint();

    // 3. Hash the candidates.
    let mut by_hash: HashMap<(u64, String), Vec<usize>> = HashMap::new();
    let mut done = 0u64;
    for index in candidates {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let (path, size, _) = &files[index];
        if let Ok(digest) = hash_file(path, cancel) {
            by_hash.entry((*size, digest)).or_default().push(index);
        }
        done += 1;
        hashed.store(done, Ordering::Relaxed);
        if done % 8 == 0 {
            egui.request_repaint();
        }
    }

    // 4. Build the groups.
    let mut groups: Vec<DupGroup> = Vec::new();
    for ((size, hash), indexes) in by_hash {
        if indexes.len() < 2 {
            continue;
        }
        let mut entries: Vec<DupFile> = indexes
            .iter()
            .map(|i| {
                let (path, file_size, modified) = &files[*i];
                DupFile { path: path.clone(), size: *file_size, modified: *modified, delete: false }
            })
            .collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        groups.push(DupGroup { size, hash, files: entries });
    }
    groups.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then_with(|| a.hash.cmp(&b.hash)));
    Ok(groups)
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

// --------------------------------------------------------------- tool impl

impl DuplicateFinder {
    fn parse_extensions(&self) -> Vec<String> {
        self.ext_filter
            .split(|c| c == ',' || c == ' ' || c == ';')
            .map(|s| s.trim().trim_start_matches('.').to_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn start_scan(&mut self, egui: &egui::Context) {
        let Some(root) = self.folder.clone() else { return };
        let extensions = self.parse_extensions();
        let min_size = self.min_size;
        let (tx, channel) = Channel::new();
        self.scan_channel = Some(channel);
        self.scanning = true;
        self.groups.clear();
        self.summary = None;
        self.last_error = None;
        self.scanned = 0;
        self.scan_cancel = Arc::new(AtomicBool::new(false));
        self.scan_count = Arc::new(AtomicU64::new(0));
        self.hash_count = Arc::new(AtomicU64::new(0));
        self.hash_total = Arc::new(AtomicU64::new(0));
        let cancel = self.scan_cancel.clone();
        let scanned = self.scan_count.clone();
        let hashed = self.hash_count.clone();
        let total = self.hash_total.clone();
        let ctx = egui.clone();
        std::thread::spawn(move || {
            let result = scan_folder(&root, min_size, &extensions, &cancel, &scanned, &hashed, &total, &ctx);
            let msg = match result {
                Ok(groups) => ScanMsg::Done { groups, cancelled: false },
                Err(e) if e == "cancelled" => ScanMsg::Done { groups: Vec::new(), cancelled: true },
                Err(e) => ScanMsg::Failed(e),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn select_keep(&mut self, mode: KeepMode) {
        for group in self.groups.iter_mut() {
            if group.files.is_empty() {
                continue;
            }
            let keeper = match mode {
                KeepMode::First => 0,
                KeepMode::Newest => {
                    let mut best = 0usize;
                    for (i, file) in group.files.iter().enumerate() {
                        if file.modified > group.files[best].modified {
                            best = i;
                        }
                    }
                    best
                }
                KeepMode::Oldest => {
                    let mut best = 0usize;
                    for (i, file) in group.files.iter().enumerate() {
                        if file.modified < group.files[best].modified {
                            best = i;
                        }
                    }
                    best
                }
            };
            for (i, file) in group.files.iter_mut().enumerate() {
                file.delete = i != keeper;
            }
        }
    }

    fn selected(&self) -> (usize, u64) {
        let mut count = 0usize;
        let mut bytes = 0u64;
        for group in self.groups.iter() {
            for file in group.files.iter() {
                if file.delete {
                    count += 1;
                    bytes = bytes.saturating_add(file.size);
                }
            }
        }
        (count, bytes)
    }

    fn start_delete(&mut self, egui: &egui::Context) {
        let targets: Vec<PathBuf> = self
            .groups
            .iter()
            .flat_map(|g| g.files.iter())
            .filter(|f| f.delete)
            .map(|f| f.path.clone())
            .collect();
        if targets.is_empty() {
            return;
        }
        let (tx, channel) = Channel::new();
        self.del_channel = Some(channel);
        self.deleting = true;
        self.del_summary = None;
        let ctx = egui.clone();
        std::thread::spawn(move || {
            let mut deleted: Vec<PathBuf> = Vec::new();
            let mut freed = 0u64;
            let mut errors: Vec<String> = Vec::new();
            for path in targets {
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                match std::fs::remove_file(&path) {
                    Ok(()) => {
                        freed = freed.saturating_add(size);
                        deleted.push(path);
                    }
                    Err(e) => errors.push(format!("{}: {e}", util::file_name(&path))),
                }
            }
            let _ = tx.send(DelMsg::Done { deleted, freed, errors });
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &mut ToolCtx) {
        let msgs: Vec<ScanMsg> = self.scan_channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let scan_finished = self.scan_channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        for msg in msgs {
            match msg {
                ScanMsg::Done { groups, cancelled } => {
                    self.scanned = self.scan_count.load(Ordering::Relaxed);
                    self.groups = groups;
                    self.select_keep(KeepMode::First);
                    if cancelled {
                        self.summary = Some("The scan was cancelled.".to_string());
                        ctx.toasts.info("Scan cancelled");
                    } else if self.groups.is_empty() {
                        self.summary = Some(format!(
                            "No duplicates found in {} scanned file(s).",
                            self.scanned
                        ));
                        ctx.toasts.success("No duplicates found");
                    } else {
                        let wasted: u64 = self.groups.iter().map(|g| g.wasted()).sum();
                        let files: usize = self.groups.iter().map(|g| g.files.len()).sum();
                        self.summary = Some(format!(
                            "{} duplicate group(s), {} file(s), {} can be freed.",
                            self.groups.len(),
                            files,
                            util::format_bytes(wasted)
                        ));
                        ctx.toasts.success(format!("{} duplicate group(s) found", self.groups.len()));
                    }
                }
                ScanMsg::Failed(err) => {
                    self.last_error = Some(err.clone());
                    ctx.toasts.error(format!("Scan failed: {err}"));
                }
            }
        }
        if scan_finished {
            self.scan_channel = None;
            self.scanning = false;
        }

        let msgs: Vec<DelMsg> = self.del_channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let del_finished = self.del_channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        for msg in msgs {
            match msg {
                DelMsg::Done { deleted, freed, errors } => {
                    for group in self.groups.iter_mut() {
                        group.files.retain(|f| !deleted.iter().any(|d| d == &f.path));
                    }
                    self.groups.retain(|g| g.files.len() > 1);
                    self.del_summary = Some(format!(
                        "{} file(s) deleted, {} freed.",
                        deleted.len(),
                        util::format_bytes(freed)
                    ));
                    if errors.is_empty() {
                        ctx.toasts.success(format!("Freed {}", util::format_bytes(freed)));
                    } else {
                        self.last_error = Some(errors.join("\n"));
                        ctx.toasts.warning(format!("{} file(s) could not be deleted", errors.len()));
                    }
                }
            }
        }
        if del_finished {
            self.del_channel = None;
            self.deleting = false;
        }
    }

    fn groups_ui(&mut self, ui: &mut Ui) {
        let p = palette();
        let shown = self.groups.len().min(MAX_GROUPS);
        for gi in 0..shown {
            let (size, count, wasted, hash) = {
                let group = &self.groups[gi];
                (group.size, group.files.len(), group.wasted(), group.hash.clone())
            };
            ui::card_flush(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    crate::icons::show(ui, "copy", 15.0, p.accent);
                    ui.label(
                        RichText::new(format!("{} x {}", count, util::format_bytes(size)))
                            .font(theme::font(13.0, "semibold"))
                            .color(p.text),
                    );
                    ui::badge(ui, &format!("{} wasted", util::format_bytes(wasted)), p.warning);
                    ui.label(
                        RichText::new(util::truncate_middle(&hash, 18))
                            .font(theme::mono(11.0))
                            .color(p.faint),
                    );
                });
                ui.add_space(4.0);
                for fi in 0..self.groups[gi].files.len() {
                    let (path_text, modified) = {
                        let file = &self.groups[gi].files[fi];
                        (file.path.to_string_lossy().to_string(), format_time(file.modified))
                    };
                    ui.horizontal(|ui| {
                        let delete = &mut self.groups[gi].files[fi].delete;
                        ui.checkbox(delete, "");
                        ui.label(
                            RichText::new(util::truncate_middle(&path_text, 70))
                                .font(theme::font(12.0, "medium"))
                                .color(p.text),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(modified)
                                    .font(theme::font(11.0, "medium"))
                                    .color(p.faint),
                            );
                        });
                    });
                }
                ui.add_space(8.0);
            });
            ui.add_space(8.0);
        }
        if self.groups.len() > MAX_GROUPS {
            ui.label(
                RichText::new(format!(
                    "Showing the first {MAX_GROUPS} of {} groups.",
                    self.groups.len()
                ))
                .font(theme::font(12.0, "medium"))
                .color(p.faint),
            );
        }
    }
}

impl Tool for DuplicateFinder {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "duplicate-finder",
            "Duplicate Finder",
            "Find and remove duplicate files",
            "copy",
            Tab::Files,
        )
        .with_keywords(&["duplicates", "same files", "dedupe", "hash"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        self.poll(ctx);

        ui::scroll_area(ui, "duplicate_finder", |ui| {
            // --- scan settings ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Folder to scan");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let text = self
                        .folder
                        .as_ref()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|| "No folder selected".to_string());
                    ui.label(RichText::new(util::truncate_middle(&text, 70)).color(p.text));
                    if ui::primary_button(ui, "Browse").clicked() {
                        let dialog = rfd::FileDialog::new().set_title("Select a folder to scan");
                        let picked = match self.folder.as_ref() {
                            Some(dir) => dialog.set_directory(dir).pick_folder(),
                            None => dialog.pick_folder(),
                        };
                        if let Some(dir) = picked {
                            self.folder = Some(dir);
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Minimum size").color(p.muted));
                    let mut min_size = self.min_size;
                    let current = MIN_SIZES
                        .iter()
                        .find(|(value, _)| *value == min_size)
                        .map(|(_, label)| *label)
                        .unwrap_or("Any size");
                    egui::ComboBox::from_id_salt("df_min_size")
                        .selected_text(current)
                        .width(140.0)
                        .show_ui(ui, |ui| {
                            for (value, label) in MIN_SIZES {
                                ui.selectable_value(&mut min_size, value, label);
                            }
                        });
                    self.min_size = min_size;
                    ui.add_space(8.0);
                    ui.label(RichText::new("Extensions").color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.ext_filter)
                            .hint_text("all files, or jpg, png")
                            .desired_width(180.0),
                    );
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let can_scan = self.folder.is_some() && !self.scanning && !self.deleting;
                    if action_button(ui, can_scan, "Scan for duplicates").clicked() {
                        self.start_scan(ctx.egui);
                    }
                    if self.scanning && ui::secondary_button(ui, "Cancel").clicked() {
                        self.scan_cancel.store(true, Ordering::Relaxed);
                    }
                });
                if self.scanning {
                    let scanned = self.scan_count.load(Ordering::Relaxed);
                    let hashed = self.hash_count.load(Ordering::Relaxed);
                    let total = self.hash_total.load(Ordering::Relaxed);
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("Files scanned: {scanned}"))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    ui.label(
                        RichText::new(format!("Candidates hashed: {hashed} of {total}"))
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    if total > 0 {
                        ui::progress_bar(ui, util::percent(hashed as f64, total as f64) / 100.0, p.accent);
                    } else {
                        ui::progress_bar(ui, 0.0, p.accent);
                    }
                }
                if let Some(summary) = self.summary.clone() {
                    ui.add_space(6.0);
                    ui.label(RichText::new(summary).color(p.text));
                }
                if let Some(err) = self.last_error.clone() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).color(p.danger));
                }
            });
            ui.add_space(10.0);

            // --- results ---
            if !self.groups.is_empty() {
                ui::card(ui, |ui| {
                    ui::card_title(ui, "Duplicate groups");
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Selection").color(p.muted));
                        for mode in [KeepMode::First, KeepMode::Newest, KeepMode::Oldest] {
                            if ui::secondary_button(ui, mode.label()).clicked() {
                                self.select_keep(mode);
                            }
                        }
                        if ui::secondary_button(ui, "Delete nothing").clicked() {
                            for group in self.groups.iter_mut() {
                                for file in group.files.iter_mut() {
                                    file.delete = false;
                                }
                            }
                        }
                    });
                    ui.add_space(6.0);
                    let (count, bytes) = self.selected();
                    ui.horizontal_wrapped(|ui| {
                        ui::badge(ui, &format!("{count} file(s) selected"), p.accent);
                        ui::badge(ui, &format!("{} to free", util::format_bytes(bytes)), p.warning);
                        if action_button(ui, count > 0 && !self.deleting && !self.scanning, "Delete selected")
                            .clicked()
                        {
                            if ctx.config.confirm_destructive {
                                self.confirm_open = true;
                            } else {
                                self.start_delete(ctx.egui);
                            }
                        }
                    });
                    if let Some(summary) = self.del_summary.clone() {
                        ui.add_space(6.0);
                        ui.label(RichText::new(summary).color(p.success));
                    }
                });
                ui.add_space(10.0);
                self.groups_ui(ui);
            } else if !self.scanning {
                ui::card(ui, |ui| {
                    ui::empty_state(
                        ui,
                        "copy",
                        "No duplicates yet",
                        "Pick a folder and start a scan to group identical files",
                    );
                });
            }
        });

        if self.confirm_open {
            let (count, bytes) = self.selected();
            let mut confirm = ui::Confirm::new(
                "Delete duplicates",
                &format!("{count} file(s) ({}) will be permanently deleted from disk.", util::format_bytes(bytes)),
            )
            .with_yes("Delete");
            confirm.open = true;
            confirm.show(ctx.egui, || {
                self.start_delete(ctx.egui);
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
    registry.register(Box::new(DuplicateFinder::default()));
}
