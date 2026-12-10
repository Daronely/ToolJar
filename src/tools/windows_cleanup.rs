//! Windows Cleanup tool.
//!
//! Scans the usual junk locations on a background thread, reports every
//! category with its total size and an expandable list of the exact files that
//! would be removed, and then deletes only what the user selected. Files that
//! are locked by another process are skipped and reported instead of raising an
//! error storm.

use egui::{Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{file_name, format_bytes, truncate_middle};

const MAX_FILES_PER_CATEGORY: usize = 4000;
const MAX_DEPTH: usize = 12;
const FILE_ROW_H: f32 = 22.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CatId {
    UserTemp,
    WindowsTemp,
    UpdateCache,
    ThumbnailCache,
    ChromeCache,
    EdgeCache,
    FirefoxCache,
    CrashDumps,
    Logs,
    Prefetch,
    DeliveryOptimisation,
    RecycleBin,
    WindowsOld,
}

impl CatId {
    const ALL: [CatId; 13] = [
        CatId::UserTemp,
        CatId::WindowsTemp,
        CatId::UpdateCache,
        CatId::ThumbnailCache,
        CatId::ChromeCache,
        CatId::EdgeCache,
        CatId::FirefoxCache,
        CatId::CrashDumps,
        CatId::Logs,
        CatId::Prefetch,
        CatId::DeliveryOptimisation,
        CatId::RecycleBin,
        CatId::WindowsOld,
    ];

    fn title(self) -> &'static str {
        match self {
            CatId::UserTemp => "User temporary files",
            CatId::WindowsTemp => "Windows temporary files",
            CatId::UpdateCache => "Windows Update cache",
            CatId::ThumbnailCache => "Thumbnail and icon cache",
            CatId::ChromeCache => "Chrome cache",
            CatId::EdgeCache => "Edge cache",
            CatId::FirefoxCache => "Firefox cache",
            CatId::CrashDumps => "Crash dumps",
            CatId::Logs => "Log files",
            CatId::Prefetch => "Prefetch files",
            CatId::DeliveryOptimisation => "Delivery Optimisation",
            CatId::RecycleBin => "Recycle Bin",
            CatId::WindowsOld => "Previous Windows installation",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            CatId::UserTemp | CatId::WindowsTemp => "file",
            CatId::UpdateCache => "download",
            CatId::ThumbnailCache => "image",
            CatId::ChromeCache | CatId::EdgeCache | CatId::FirefoxCache => "globe",
            CatId::CrashDumps => "bug",
            CatId::Logs => "file-text",
            CatId::Prefetch => "zap",
            CatId::DeliveryOptimisation => "cloud",
            CatId::RecycleBin => "trash",
            CatId::WindowsOld => "folder",
        }
    }

    fn description(self) -> &'static str {
        match self {
            CatId::UserTemp => "Temporary files created by your applications",
            CatId::WindowsTemp => "Temporary files created by Windows",
            CatId::UpdateCache => "Downloaded update packages that are already installed",
            CatId::ThumbnailCache => "Cached thumbnails and icons, rebuilt on demand",
            CatId::ChromeCache => "Cached pages, scripts and images of Chrome profiles",
            CatId::EdgeCache => "Cached pages, scripts and images of Edge profiles",
            CatId::FirefoxCache => "Cached pages, scripts and images of Firefox profiles",
            CatId::CrashDumps => "Memory dumps and error reports from crashed programs",
            CatId::Logs => "Diagnostic logs that are no longer needed",
            CatId::Prefetch => "Prefetch data, Windows rebuilds it automatically",
            CatId::DeliveryOptimisation => "Cached update files shared with other machines",
            CatId::RecycleBin => "Files that are already in the Recycle Bin",
            CatId::WindowsOld => "Leftover of a previous Windows installation",
        }
    }

    fn needs_admin(self) -> bool {
        !matches!(self, CatId::UserTemp | CatId::ChromeCache | CatId::EdgeCache | CatId::FirefoxCache)
    }
}

struct FileEntry {
    path: PathBuf,
    size: u64,
    selected: bool,
}

struct Category {
    id: CatId,
    files: Vec<FileEntry>,
    total: u64,
    scanned: bool,
    expanded: bool,
    truncated: bool,
}

impl Category {
    fn new(id: CatId) -> Self {
        Self {
            id,
            files: Vec::new(),
            total: 0,
            scanned: false,
            expanded: false,
            truncated: false,
        }
    }

    fn selected_size(&self) -> u64 {
        self.files.iter().filter(|f| f.selected).map(|f| f.size).sum()
    }

    fn selected_count(&self) -> usize {
        self.files.iter().filter(|f| f.selected).count()
    }

    fn set_all(&mut self, selected: bool) {
        for file in &mut self.files {
            file.selected = selected;
        }
    }
}

struct CleanResult {
    title: &'static str,
    removed: usize,
    skipped: usize,
    freed: u64,
    errors: Vec<String>,
}

enum ScanEvent {
    Category { index: usize, files: Vec<FileEntry>, total: u64, truncated: bool },
    Finished,
}

enum CleanEvent {
    Category(CleanResult),
    Finished { freed: u64 },
}

pub struct WindowsCleanup {
    categories: Vec<Category>,
    scan: Option<Channel<ScanEvent>>,
    clean: Option<Channel<CleanEvent>>,
    cancel: Arc<AtomicBool>,
    scanning: bool,
    cleaning: bool,
    scanned_categories: usize,
    results: Vec<CleanResult>,
    freed: u64,
    message: Option<String>,
    confirm: ui::Confirm,
    confirm_clean: bool,
    scanned_once: bool,
}

impl Default for WindowsCleanup {
    fn default() -> Self {
        Self {
            categories: CatId::ALL.iter().map(|id| Category::new(*id)).collect(),
            scan: None,
            clean: None,
            cancel: Arc::new(AtomicBool::new(false)),
            scanning: false,
            cleaning: false,
            scanned_categories: 0,
            results: Vec::new(),
            freed: 0,
            message: None,
            confirm: ui::Confirm::new("Clean selected categories", "Are you sure?"),
            confirm_clean: false,
            scanned_once: false,
        }
    }
}

impl WindowsCleanup {
    fn start_scan(&mut self, ctx: &ToolCtx) {
        self.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.categories = CatId::ALL.iter().map(|id| Category::new(*id)).collect();
        self.results.clear();
        self.freed = 0;
        self.message = None;
        self.scanning = true;
        self.scanned_categories = 0;
        self.scanned_once = true;

        let (tx, channel) = Channel::new();
        self.scan = Some(channel);
        let egui = ctx.egui.clone();

        std::thread::spawn(move || {
            for (index, id) in CatId::ALL.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let mut files = Vec::new();
                let mut budget = MAX_FILES_PER_CATEGORY;
                for root in roots(*id) {
                    if !root.exists() {
                        continue;
                    }
                    walk(&root, *id, &mut files, &mut budget, 0, &cancel);
                }
                let truncated = budget == 0;
                let total: u64 = files.iter().map(|f| f.size).sum();
                let _ = tx.send(ScanEvent::Category { index, files, total, truncated });
                egui.request_repaint();
            }
            let _ = tx.send(ScanEvent::Finished);
            egui.request_repaint();
        });
    }

    fn start_clean(&mut self, ctx: &ToolCtx) {
        if self.cleaning {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.cleaning = true;
        self.results.clear();
        self.freed = 0;
        self.message = None;

        let work: Vec<(usize, &'static str, Vec<PathBuf>)> = self
            .categories
            .iter()
            .enumerate()
            .map(|(index, category)| {
                (
                    index,
                    category.id.title(),
                    category
                        .files
                        .iter()
                        .filter(|f| f.selected)
                        .map(|f| f.path.clone())
                        .collect::<Vec<_>>(),
                )
            })
            .filter(|(_, _, paths)| !paths.is_empty())
            .collect();

        let (tx, channel) = Channel::new();
        self.clean = Some(channel);
        let egui = ctx.egui.clone();

        std::thread::spawn(move || {
            let mut freed = 0u64;
            for (_index, title, paths) in work {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let mut removed = 0usize;
                let mut skipped = 0usize;
                let mut gained = 0u64;
                let mut errors = Vec::new();
                for path in &paths {
                    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    match std::fs::remove_file(path) {
                        Ok(()) => {
                            removed += 1;
                            gained += size;
                        }
                        Err(e) => {
                            skipped += 1;
                            if errors.len() < 6 {
                                errors.push(format!("{}: {}", file_name(path), e));
                            }
                        }
                    }
                }
                freed += gained;
                let _ = tx.send(CleanEvent::Category(CleanResult {
                    title,
                    removed,
                    skipped,
                    freed: gained,
                    errors,
                }));
                egui.request_repaint();
            }
            let _ = tx.send(CleanEvent::Finished { freed });
            egui.request_repaint();
        });
    }

    fn poll(&mut self) {
        if let Some(channel) = &mut self.scan {
            for event in channel.drain() {
                match event {
                    ScanEvent::Category { index, files, total, truncated } => {
                        if let Some(category) = self.categories.get_mut(index) {
                            category.files = files;
                            category.total = total;
                            category.truncated = truncated;
                            category.scanned = true;
                        }
                        self.scanned_categories += 1;
                    }
                    ScanEvent::Finished => self.scanning = false,
                }
            }
        }
        if let Some(channel) = &mut self.clean {
            for event in channel.drain() {
                match event {
                    CleanEvent::Category(result) => self.results.push(result),
                    CleanEvent::Finished { freed } => {
                        self.cleaning = false;
                        self.freed = freed;
                    }
                }
            }
        }
    }

    fn selected_total(&self) -> (u64, usize) {
        let mut size = 0;
        let mut count = 0;
        for category in &self.categories {
            size += category.selected_size();
            count += category.selected_count();
        }
        (size, count)
    }
}

impl Tool for WindowsCleanup {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "windows-cleanup",
            "Windows Cleanup",
            "Find and remove temporary and cached files",
            "brush",
            Tab::System,
        )
        .with_keywords(&["clean", "temp", "cache", "disk space", "junk"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.poll();
        if self.scanning || self.cleaning {
            ctx.egui.request_repaint_after(Duration::from_millis(200));
        }

        let p = palette();
        let (selected_size, selected_count) = self.selected_total();
        let total_size: u64 = self.categories.iter().map(|c| c.total).sum();
        let busy = self.scanning || self.cleaning;

        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui::primary_button(ui, "Scan").clicked() && !busy {
                    self.start_scan(ctx);
                }
                let clean_label = format!("Clean selected ({})", format_bytes(selected_size));
                if ui::danger_button(ui, &clean_label).clicked() && !busy && selected_count > 0 {
                    if ctx.config.confirm_destructive {
                        self.confirm = ui::Confirm::new(
                            "Clean selected categories",
                            &format!(
                                "{} files ({}) will be deleted permanently. This cannot be undone.",
                                selected_count,
                                format_bytes(selected_size)
                            ),
                        )
                        .with_yes("Delete files");
                        self.confirm.open = true;
                        self.confirm_clean = true;
                    } else {
                        self.start_clean(ctx);
                    }
                }
                if ui::secondary_button(ui, "Select all").clicked() {
                    for category in &mut self.categories {
                        category.set_all(true);
                    }
                }
                if ui::secondary_button(ui, "Select none").clicked() {
                    for category in &mut self.categories {
                        category.set_all(false);
                    }
                }
                if busy {
                    if ui::secondary_button(ui, "Cancel").clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                    ui.label(
                        RichText::new(if self.scanning { "Scanning..." } else { "Cleaning..." }).color(p.muted),
                    );
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "{} found in total, {} selected ({} files)",
                    format_bytes(total_size),
                    format_bytes(selected_size),
                    selected_count
                ))
                .font(theme::font(12.0, "medium"))
                .color(p.muted),
            );
            if self.scanning {
                let fraction = self.scanned_categories as f32 / CatId::ALL.len() as f32;
                ui.add_space(6.0);
                ui::progress_bar(ui, fraction, p.accent);
            }
            if let Some(message) = &self.message {
                ui.add_space(4.0);
                ui.label(RichText::new(message).color(p.muted));
            }
        });
        ui.add_space(8.0);

        if !self.scanned_once {
            ui::card(ui, |ui| {
                ui::empty_state(
                    ui,
                    "brush",
                    "Nothing scanned yet",
                    "Run a scan to see how much space can be reclaimed.",
                );
            });
        } else {
            let mut toggles: Vec<(usize, Option<usize>)> = Vec::new();
            let mut expands: Vec<usize> = Vec::new();
            ui::scroll_area(ui, "cleanup-categories", |ui| {
                for (index, category) in self.categories.iter().enumerate() {
                    draw_category(ui, index, category, &mut toggles, &mut expands);
                    ui.add_space(8.0);
                }
            });
            for index in expands {
                if let Some(category) = self.categories.get_mut(index) {
                    category.expanded = !category.expanded;
                }
            }
            for (category_index, file_index) in toggles {
                if let Some(category) = self.categories.get_mut(category_index) {
                    match file_index {
                        Some(file) => {
                            if let Some(entry) = category.files.get_mut(file) {
                                entry.selected = !entry.selected;
                            }
                        }
                        None => {
                            let target = category.selected_count() == 0;
                            category.set_all(target);
                        }
                    }
                }
            }

            if !self.results.is_empty() || self.freed > 0 {
                ui.add_space(8.0);
                ui::card(ui, |ui| {
                    ui::card_title(ui, "Results");
                    ui.add_space(4.0);
                    for result in &self.results {
                        ui.horizontal(|ui| {
                            crate::icons::show(
                                ui,
                                if result.skipped == 0 { "circle-check" } else { "alert-triangle" },
                                14.0,
                                if result.skipped == 0 { p.success } else { p.warning },
                            );
                            ui.add_space(4.0);
                            ui.label(RichText::new(result.title).color(p.text));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} removed, {} skipped, {} freed",
                                        result.removed,
                                        result.skipped,
                                        format_bytes(result.freed)
                                    ))
                                    .font(theme::font(12.0, "medium"))
                                    .color(p.muted),
                                );
                            });
                        });
                        for error in &result.errors {
                            ui.label(
                                RichText::new(format!("  {error}"))
                                    .font(theme::font(11.0, "medium"))
                                    .color(p.faint),
                            );
                        }
                    }
                    if !self.cleaning {
                        ui.add_space(6.0);
                        ui::soft_separator(ui);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Total space freed: {}", format_bytes(self.freed)))
                                .font(theme::font(14.0, "semibold"))
                                .color(p.success),
                        );
                    }
                });
            }
        }

        if self.confirm_clean {
            let mut confirmed = false;
            self.confirm.show(ctx.egui, || confirmed = true);
            if confirmed {
                self.confirm_clean = false;
                self.start_clean(ctx);
            } else if !self.confirm.open {
                self.confirm_clean = false;
            }
        }
    }
}

fn draw_category(
    ui: &mut Ui,
    index: usize,
    category: &Category,
    toggles: &mut Vec<(usize, Option<usize>)>,
    expands: &mut Vec<usize>,
) {
    let p = palette();
    let selected_count = category.selected_count();
    let all_selected = !category.files.is_empty() && selected_count == category.files.len();
    let none_selected = selected_count == 0;

    ui::card(ui, |ui| {
        ui.horizontal(|ui| {
            let checkbox_rect = Rect::from_min_size(ui.cursor().min + Vec2::new(2.0, 4.0), Vec2::splat(16.0));
            let response = ui.interact(checkbox_rect, egui::Id::new(("cleanup-cat", index)), Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            draw_checkbox(ui, checkbox_rect, all_selected, !all_selected && !none_selected);
            ui.add_space(24.0);

            crate::icons::show(ui, category.id.icon(), 16.0, p.accent);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(category.id.title()).font(theme::font(13.0, "semibold")).color(p.text));
                ui.label(
                    RichText::new(category.id.description())
                        .font(theme::font(11.0, "medium"))
                        .color(p.muted),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !category.scanned {
                    ui.label(RichText::new("...").color(p.muted));
                } else {
                    let chevron = if category.expanded { "chevron-down" } else { "chevron-right" };
                    let icon_response = crate::icons::show(ui, chevron, 16.0, p.muted);
                    if icon_response.clicked() {
                        expands.push(index);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format_bytes(category.selected_size()))
                            .font(theme::font(13.0, "semibold"))
                            .color(if selected_count > 0 { p.text } else { p.muted }),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("{} files", category.files.len()))
                            .font(theme::font(11.0, "medium"))
                            .color(p.muted),
                    );
                }
            });
            if response.clicked() {
                toggles.push((index, None));
            }
        });

        if category.id.needs_admin() {
            ui.label(
                RichText::new("Administrator rights may be required to remove these files.")
                    .font(theme::font(11.0, "medium"))
                    .color(p.faint),
            );
        }
        if category.expanded && !category.files.is_empty() {
            ui.add_space(6.0);
            ui::soft_separator(ui);
            let width = ui.available_width();
            egui::ScrollArea::vertical()
                .id_salt(("cleanup-files", index))
                .max_height(220.0)
                .auto_shrink([false, false])
                .show_rows(ui, FILE_ROW_H, category.files.len(), |ui, range| {
                    for file_index in range {
                        let Some(file) = category.files.get(file_index) else {
                            continue;
                        };
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(width, FILE_ROW_H), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(rect, theme::rounding(4), p.card_hover);
                        }
                        let box_rect =
                            Rect::from_min_size(Pos2::new(rect.left() + 4.0, rect.center().y - 7.0), Vec2::splat(14.0));
                        draw_checkbox(ui, box_rect, file.selected, false);
                        let path_text = truncate_middle(&file.path.to_string_lossy(), ((width - 110.0) / 6.4).max(10.0) as usize);
                        let galley = ui.painter().layout_no_wrap(
                            path_text,
                            theme::mono(11.0),
                            if file.selected { p.text } else { p.muted },
                        );
                        ui.painter().galley(
                            Pos2::new(rect.left() + 26.0, rect.center().y - galley.size().y / 2.0),
                            galley,
                            if file.selected { p.text } else { p.muted },
                        );
                        let size_galley = ui.painter().layout_no_wrap(
                            format_bytes(file.size),
                            theme::mono(11.0),
                            p.muted,
                        );
                        ui.painter().galley(
                            Pos2::new(rect.right() - size_galley.size().x - 6.0, rect.center().y - size_galley.size().y / 2.0),
                            size_galley,
                            p.muted,
                        );
                        if response.clicked() {
                            toggles.push((index, Some(file_index)));
                        }
                    }
                });
            if category.truncated {
                ui.label(
                    RichText::new("Only the first files are listed; the scan stopped at the limit.")
                        .font(theme::font(11.0, "medium"))
                        .color(p.faint),
                );
            }
        }
    });
}

fn draw_checkbox(ui: &Ui, rect: Rect, checked: bool, indeterminate: bool) {
    let p = palette();
    if checked || indeterminate {
        ui.painter().rect_filled(
            rect,
            theme::rounding(4),
            if indeterminate { p.accent_soft() } else { p.accent },
        );
        if checked {
            crate::icons::paint_at(ui, rect.shrink(3.0), "check", p.on_accent);
        } else {
            ui.painter().rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + 3.0, rect.center().y - 1.5),
                    Vec2::new(rect.width() - 6.0, 3.0),
                ),
                theme::rounding(1),
                p.accent,
            );
        }
    } else {
        ui.painter()
            .rect_stroke(rect, theme::rounding(4), Stroke::new(1.0_f32, p.border));
    }
}

// --------------------------------------------------------------- scanning

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty()).map(PathBuf::from)
}

fn windows_dir() -> PathBuf {
    env_path("SystemRoot").unwrap_or_else(|| PathBuf::from("C:\\Windows"))
}

fn local_app_data() -> Option<PathBuf> {
    env_path("LOCALAPPDATA")
}

fn system_drive() -> PathBuf {
    env_path("SystemDrive").unwrap_or_else(|| PathBuf::from("C:"))
}

fn roots(id: CatId) -> Vec<PathBuf> {
    let windows = windows_dir();
    match id {
        CatId::UserTemp => {
            let mut out = Vec::new();
            out.push(std::env::temp_dir());
            if let Some(local) = local_app_data() {
                out.push(local.join("Temp"));
            }
            out
        }
        CatId::WindowsTemp => vec![windows.join("Temp")],
        CatId::UpdateCache => vec![windows.join("SoftwareDistribution").join("Download")],
        CatId::ThumbnailCache => local_app_data()
            .map(|local| vec![local.join("Microsoft\\Windows\\Explorer")])
            .unwrap_or_default(),
        CatId::ChromeCache => browser_roots("Google\\Chrome\\User Data"),
        CatId::EdgeCache => browser_roots("Microsoft\\Edge\\User Data"),
        CatId::FirefoxCache => firefox_roots(),
        CatId::CrashDumps => {
            let mut out = vec![windows.join("Minidump")];
            if let Some(local) = local_app_data() {
                out.push(local.join("CrashDumps"));
                out.push(local.join("Microsoft\\Windows\\WER\\ReportArchive"));
                out.push(local.join("Microsoft\\Windows\\WER\\ReportQueue"));
            }
            out
        }
        CatId::Logs => {
            let mut out = vec![windows.join("Logs"), windows.join("Logs\\CBS"), windows.join("Logs\\WindowsUpdate")];
            if let Some(local) = local_app_data() {
                out.push(local.join("Microsoft\\Windows\\WER"));
            }
            out
        }
        CatId::Prefetch => vec![windows.join("Prefetch")],
        CatId::DeliveryOptimisation => vec![
            windows.join("SoftwareDistribution").join("DeliveryOptimization"),
            system_drive().join("ProgramData\\Microsoft\\Network\\Downloader"),
        ],
        CatId::RecycleBin => vec![system_drive().join("$Recycle.Bin")],
        CatId::WindowsOld => vec![system_drive().join("Windows.old")],
    }
}

fn browser_roots(relative: &str) -> Vec<PathBuf> {
    let Some(local) = local_app_data() else {
        return Vec::new();
    };
    let base = local.join(relative);
    let mut out = Vec::new();
    if let Ok(reader) = std::fs::read_dir(&base) {
        for item in reader.flatten() {
            let path = item.path();
            if !path.is_dir() {
                continue;
            }
            for cache in ["Cache", "Code Cache", "GPUCache", "Service Worker\\CacheStorage"] {
                out.push(path.join(cache));
            }
        }
    }
    out.push(base.join("Default\\Cache"));
    out
}

fn firefox_roots() -> Vec<PathBuf> {
    let Some(local) = local_app_data() else {
        return Vec::new();
    };
    let base = local.join("Mozilla\\Firefox\\Profiles");
    let mut out = Vec::new();
    if let Ok(reader) = std::fs::read_dir(&base) {
        for item in reader.flatten() {
            let path = item.path();
            if path.is_dir() {
                out.push(path.join("cache2"));
                out.push(path.join("startupCache"));
            }
        }
    }
    out
}

fn accepts(id: CatId, name: &str) -> bool {
    let lower = name.to_lowercase();
    match id {
        CatId::ThumbnailCache => {
            (lower.starts_with("thumbcache_") || lower.starts_with("iconcache_")) && lower.ends_with(".db")
        }
        CatId::Prefetch => lower.ends_with(".pf"),
        CatId::Logs => {
            lower.ends_with(".log") || lower.ends_with(".etl") || lower.ends_with(".old") || lower.ends_with(".txt")
        }
        CatId::CrashDumps => lower.ends_with(".dmp") || lower.ends_with(".wer") || lower.ends_with(".xml"),
        _ => true,
    }
}

fn walk(dir: &Path, id: CatId, out: &mut Vec<FileEntry>, budget: &mut usize, depth: usize, cancel: &AtomicBool) {
    if depth > MAX_DEPTH || *budget == 0 || cancel.load(Ordering::Relaxed) {
        return;
    }
    let Ok(reader) = std::fs::read_dir(dir) else {
        return;
    };
    for item in reader.flatten() {
        if *budget == 0 || cancel.load(Ordering::Relaxed) {
            return;
        }
        let Ok(file_type) = item.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = item.path();
        if file_type.is_dir() {
            walk(&path, id, out, budget, depth + 1, cancel);
        } else if file_type.is_file() {
            let name = file_name(&path);
            if !accepts(id, &name) {
                continue;
            }
            let size = item.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(FileEntry { path, size, selected: true });
            *budget -= 1;
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(WindowsCleanup::default()));
}
