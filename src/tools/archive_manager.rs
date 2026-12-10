//! Archive Manager tool.
//!
//! Lists zip, tar and tar.gz archives, extracts all or only the selected
//! entries into a chosen folder (rejecting entries that would escape the
//! destination) and creates new archives from picked files or folders.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Ui};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{file_name, format_bytes, truncate_middle};

/// Entries larger than this are not previewed.
const PREVIEW_LIMIT: u64 = 256 * 1024;
const COPY_CHUNK: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    Zip,
    Tar,
    TarGz,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Format::Zip => "Zip",
            Format::Tar => "Tar",
            Format::TarGz => "Tar.gz",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
        }
    }
}

/// One entry of an archive.
struct Entry {
    index: usize,
    name: String,
    size: u64,
    compressed: Option<u64>,
    modified: String,
    is_dir: bool,
}

/// A file or folder that will be written into a new archive.
struct Source {
    path: PathBuf,
    name: String,
    is_dir: bool,
    size: u64,
}

#[derive(Default)]
struct Progress {
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    files_done: AtomicUsize,
    files_total: AtomicUsize,
    cancel: AtomicBool,
}

#[derive(Default)]
struct Summary {
    files: usize,
    bytes: u64,
    skipped: usize,
    cancelled: bool,
    errors: Vec<String>,
    output: Option<PathBuf>,
    seconds: f64,
}

struct Preview {
    name: String,
    size: u64,
    text: String,
    truncated: bool,
    binary: bool,
}

enum Msg {
    Current(String),
    Done(Summary),
    Cancelled,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Open,
    Create,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    ExtractAll,
    ExtractSelected,
    Create,
}

pub struct ArchiveManager {
    mode: Mode,
    archive: Option<PathBuf>,
    format: Option<Format>,
    entries: Vec<Entry>,
    selected: Vec<bool>,
    filter: String,
    load_job: Job<Result<(Format, Vec<Entry>), String>>,
    load_error: Option<String>,

    dest: Option<PathBuf>,
    extract_channel: Option<Channel<Msg>>,
    extract_progress: Option<Arc<Progress>>,
    extract_started: Option<Instant>,
    extract_current: String,
    extract_summary: Option<Summary>,

    preview_job: Job<Result<Preview, String>>,
    preview: Option<Preview>,
    preview_error: Option<String>,

    sources: Vec<PathBuf>,
    create_format: Format,
    create_level: u8,
    output: Option<PathBuf>,
    create_channel: Option<Channel<Msg>>,
    create_progress: Option<Arc<Progress>>,
    create_started: Option<Instant>,
    create_current: String,
    create_summary: Option<Summary>,
    create_error: Option<String>,

    confirm: ui::Confirm,
    pending: Option<Pending>,
}

impl Default for ArchiveManager {
    fn default() -> Self {
        Self {
            mode: Mode::Open,
            archive: None,
            format: None,
            entries: Vec::new(),
            selected: Vec::new(),
            filter: String::new(),
            load_job: Job::default(),
            load_error: None,
            dest: None,
            extract_channel: None,
            extract_progress: None,
            extract_started: None,
            extract_current: String::new(),
            extract_summary: None,
            preview_job: Job::default(),
            preview: None,
            preview_error: None,
            sources: Vec::new(),
            create_format: Format::Zip,
            create_level: 6,
            output: None,
            create_channel: None,
            create_progress: None,
            create_started: None,
            create_current: String::new(),
            create_summary: None,
            create_error: None,
            confirm: ui::Confirm::new("Confirm", "Are you sure?"),
            pending: None,
        }
    }
}

impl Tool for ArchiveManager {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("archive-manager", "Archive Manager", "Create and extract zip and tar archives", "archive", Tab::Files)
            .with_keywords(&["zip", "tar", "gz", "extract", "compress"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.poll();

        let busy = self.load_job.is_running()
            || self.preview_job.is_running()
            || self.extract_channel.is_some()
            || self.create_channel.is_some();
        if busy {
            ctx.egui.request_repaint_after(Duration::from_millis(120));
        }

        let mut confirmed = false;
        let pending = self.pending;
        self.confirm.show(ctx.egui, || {
            confirmed = true;
        });
        if confirmed {
            self.pending = None;
            if let Some(pending) = pending {
                self.run_pending(pending, ctx);
            }
        }

        ui::scroll_area(ui, "archive_manager_scroll", |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.mode, Mode::Open, "Open archive");
                ui.selectable_value(&mut self.mode, Mode::Create, "Create archive");
            });
            ui.add_space(6.0);

            if self.mode == Mode::Open {
                self.open_card(ui, ctx);
                if self.archive.is_some() {
                    self.extract_card(ui, ctx);
                    self.entries_card(ui, ctx);
                    self.preview_card(ui);
                }
            } else {
                self.sources_card(ui);
                self.create_card(ui, ctx);
            }
        });
    }
}

impl ArchiveManager {
    fn poll(&mut self) {
        if let Some(result) = self.load_job.poll() {
            match result {
                Ok((format, entries)) => {
                    self.format = Some(format);
                    self.selected = vec![false; entries.len()];
                    self.entries = entries;
                    self.load_error = None;
                    self.preview = None;
                    self.preview_error = None;
                }
                Err(e) => {
                    self.entries.clear();
                    self.selected.clear();
                    self.format = None;
                    self.load_error = Some(e);
                }
            }
        }

        if let Some(result) = self.preview_job.poll() {
            match result {
                Ok(preview) => {
                    self.preview = Some(preview);
                    self.preview_error = None;
                }
                Err(e) => {
                    self.preview = None;
                    self.preview_error = Some(e);
                }
            }
        }

        self.poll_channel(true);
        self.poll_channel(false);
    }

    fn poll_channel(&mut self, extract: bool) {
        let mut finished = false;
        let mut failed: Option<String> = None;
        let mut cancelled = false;
        let mut summary: Option<Summary> = None;

        let channel = if extract { self.extract_channel.as_mut() } else { self.create_channel.as_mut() };
        if let Some(channel) = channel {
            for msg in channel.drain() {
                match msg {
                    Msg::Current(name) => {
                        if extract {
                            self.extract_current = name;
                        } else {
                            self.create_current = name;
                        }
                    }
                    Msg::Done(value) => {
                        summary = Some(value);
                        finished = true;
                    }
                    Msg::Cancelled => {
                        cancelled = true;
                        finished = true;
                    }
                    Msg::Failed(e) => {
                        failed = Some(e);
                        finished = true;
                    }
                }
            }
            if channel.is_finished() {
                finished = true;
            }
        }
        if !finished {
            return;
        }

        if extract {
            self.extract_channel = None;
            self.extract_progress = None;
            self.extract_started = None;
            self.extract_current.clear();
            if cancelled {
                self.extract_summary = None;
            } else if let Some(summary) = summary {
                self.extract_summary = Some(summary);
            }
        } else {
            self.create_channel = None;
            self.create_progress = None;
            self.create_started = None;
            self.create_current.clear();
            if cancelled {
                self.create_summary = None;
            } else if let Some(summary) = summary {
                self.create_summary = Some(summary);
            }
        }
        if let Some(e) = failed {
            if extract {
                self.load_error = Some(e);
            } else {
                self.create_error = Some(e);
            }
        }
    }

    fn run_pending(&mut self, pending: Pending, ctx: &mut ToolCtx) {
        match pending {
            Pending::ExtractAll => self.start_extract(false, ctx),
            Pending::ExtractSelected => self.start_extract(true, ctx),
            Pending::Create => self.start_create(ctx),
        }
    }

    fn open_archive(&mut self, ctx: &mut ToolCtx) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Open an archive")
            .add_filter("Archives", &["zip", "tar", "gz", "tgz"])
            .pick_file()
        else {
            return;
        };
        self.archive = Some(path.clone());
        self.entries.clear();
        self.selected.clear();
        self.preview = None;
        self.extract_summary = None;
        let egui_ctx = ctx.egui.clone();
        self.load_job = Job::spawn(&egui_ctx, move || read_archive(&path));
    }

    fn start_extract(&mut self, only_selected: bool, ctx: &mut ToolCtx) {
        let (Some(path), Some(format), Some(dest)) = (self.archive.clone(), self.format, self.dest.clone()) else {
            return;
        };
        let indices: Vec<usize> = if only_selected {
            self.selected
                .iter()
                .enumerate()
                .filter(|(_, on)| **on)
                .map(|(i, _)| self.entries[i].index)
                .collect()
        } else {
            self.entries.iter().map(|e| e.index).collect()
        };
        if indices.is_empty() {
            ctx.toasts.warning("Select at least one entry to extract");
            return;
        }
        if let Err(e) = fs::create_dir_all(&dest) {
            self.load_error = Some(format!("Could not create the destination folder: {e}"));
            return;
        }

        let progress = Arc::new(Progress::default());
        let total: u64 = indices.iter().filter_map(|i| self.entries.get(*i)).map(|e| e.size).sum();
        progress.bytes_total.store(total, Ordering::Relaxed);
        progress.files_total.store(indices.len(), Ordering::Relaxed);

        let (tx, channel) = Channel::new();
        let worker = progress.clone();
        let egui_ctx = ctx.egui.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let summary = match format {
                Format::Zip => extract_zip(&path, &indices, &dest, &worker, &tx),
                Format::Tar => extract_tar(&path, false, &indices, &dest, &worker, &tx),
                Format::TarGz => extract_tar(&path, true, &indices, &dest, &worker, &tx),
            };
            let mut summary = summary;
            summary.seconds = started.elapsed().as_secs_f64();
            if summary.cancelled {
                let _ = tx.send(Msg::Cancelled);
            } else {
                let _ = tx.send(Msg::Done(summary));
            }
            egui_ctx.request_repaint();
        });

        self.extract_channel = Some(channel);
        self.extract_progress = Some(progress);
        self.extract_started = Some(Instant::now());
        self.extract_summary = None;
        self.load_error = None;
    }

    fn start_create(&mut self, ctx: &mut ToolCtx) {
        let Some(output) = self.output.clone() else {
            return;
        };
        if self.sources.is_empty() {
            ctx.toasts.warning("Add at least one file or folder");
            return;
        }
        let plan = plan_sources(&self.sources);
        if plan.is_empty() {
            self.load_error = Some("Nothing to archive: the picked sources are empty or unreadable.".to_string());
            return;
        }
        let total: u64 = plan.iter().map(|s| s.size).sum();
        let progress = Arc::new(Progress::default());
        progress.bytes_total.store(total, Ordering::Relaxed);
        progress.files_total.store(plan.len(), Ordering::Relaxed);

        let (tx, channel) = Channel::new();
        let worker = progress.clone();
        let format = self.create_format;
        let level = self.create_level;
        let egui_ctx = ctx.egui.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            match create_archive(&plan, &output, format, level, &worker, &tx) {
                Ok(mut summary) => {
                    summary.seconds = started.elapsed().as_secs_f64();
                    summary.output = Some(output);
                    let _ = tx.send(Msg::Done(summary));
                }
                Err(e) if e == "cancelled" => {
                    let _ = tx.send(Msg::Cancelled);
                }
                Err(e) => {
                    let _ = tx.send(Msg::Failed(e));
                }
            }
            egui_ctx.request_repaint();
        });

        self.create_channel = Some(channel);
        self.create_progress = Some(progress);
        self.create_started = Some(Instant::now());
        self.create_summary = None;
        self.create_error = None;
    }

    fn start_preview(&mut self, index: usize, ctx: &mut ToolCtx) {
        let (Some(path), Some(format)) = (self.archive.clone(), self.format) else {
            return;
        };
        let egui_ctx = ctx.egui.clone();
        self.preview_job = Job::spawn(&egui_ctx, move || read_preview(&path, format, index));
    }

    fn open_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Archive");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let busy = self.load_job.is_running();
                    if ui.add_enabled(!busy, egui::Button::new("Open archive")).clicked() {
                        self.open_archive(ctx);
                    }
                    if self.archive.is_some() && ui::secondary_button(ui, "Close").clicked() {
                        self.archive = None;
                        self.entries.clear();
                        self.selected.clear();
                        self.format = None;
                        self.preview = None;
                        self.extract_summary = None;
                        self.load_error = None;
                    }
                });
            });
            ui.add_space(4.0);
            match self.archive.as_ref() {
                Some(path) => {
                    let format = self.format.map(|f| f.name()).unwrap_or("unknown format");
                    ui.label(RichText::new(file_name(path)).font(theme::font(13.0, "semibold")).color(palette().text));
                    ui.label(
                        RichText::new(format!("{}  -  {} entries", format, self.entries.len()))
                            .font(theme::font(12.0, "medium"))
                            .color(palette().muted),
                    );
                    ui.label(
                        RichText::new(truncate_middle(&path.to_string_lossy(), 80))
                            .font(theme::font(11.0, "medium"))
                            .color(palette().faint),
                    );
                }
                None => {
                    ui::empty_state(ui, "archive", "No archive open", "Open a zip, tar, tar.gz or tgz file to list its contents.");
                }
            }
            if self.load_job.is_running() {
                ui.add_space(6.0);
                ui.label(RichText::new("Reading archive...").color(palette().muted));
            }
            if let Some(error) = self.load_error.clone() {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(palette().danger));
            }
        });
        ui.add_space(8.0);
    }

    fn extract_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let busy = self.extract_channel.is_some();
        let selected_count = self.selected.iter().filter(|on| **on).count();

        ui::card(ui, |ui| {
            ui::card_title(ui, "Extract");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let dest = self
                    .dest
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "No folder selected".to_string());
                ui.label(RichText::new("Destination:").color(palette().muted));
                ui.label(RichText::new(truncate_middle(&dest, 46)).color(palette().text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Pick folder")).clicked() {
                        self.dest = rfd::FileDialog::new().set_title("Pick the destination folder").pick_folder();
                    }
                });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = self.dest.is_some() && !self.entries.is_empty();
                if ui.add_enabled(!busy && ready, egui::Button::new("Extract all")).clicked() {
                    self.ask(Pending::ExtractAll, ctx);
                }
                if ui.add_enabled(!busy && ready && selected_count > 0, egui::Button::new(format!("Extract selected ({selected_count})"))).clicked() {
                    self.ask(Pending::ExtractSelected, ctx);
                }
                if busy && ui::danger_button(ui, "Cancel").clicked() {
                    if let Some(progress) = self.extract_progress.as_ref() {
                        progress.cancel.store(true, Ordering::Relaxed);
                    }
                }
            });

            if let Some(progress) = self.extract_progress.clone() {
                let elapsed = self.extract_started.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
                let current = self.extract_current.clone();
                draw_progress(ui, &progress, elapsed, &current);
            }

            if let Some(summary) = self.extract_summary.as_ref() {
                ui.add_space(6.0);
                ui::soft_separator(ui);
                ui.add_space(6.0);
                draw_summary(ui, summary, "Extracted");
            }
        });
        ui.add_space(8.0);
    }

    fn ask(&mut self, pending: Pending, ctx: &mut ToolCtx) {
        let needs_confirm = match pending {
            Pending::Create => self.output.as_ref().map(|p| p.exists()).unwrap_or(false),
            _ => self.dest.as_ref().map(|p| folder_has_files(p)).unwrap_or(false),
        };
        if !ctx.config.confirm_destructive || !needs_confirm {
            self.run_pending(pending, ctx);
            return;
        }
        let (title, message, yes) = match pending {
            Pending::Create => (
                "Overwrite archive",
                "The output file already exists and will be replaced. Continue?",
                "Overwrite",
            ),
            _ => (
                "Extract into a folder",
                "The destination folder already contains files. Existing files with the same name will be overwritten. Continue?",
                "Extract",
            ),
        };
        self.confirm = ui::Confirm::new(title, message).with_yes(yes);
        self.confirm.open = true;
        self.pending = Some(pending);
    }

    fn entries_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let mut preview_index: Option<usize> = None;
        let mut toggle_all: Option<bool> = None;

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Entries");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Select all").clicked() {
                        toggle_all = Some(true);
                    }
                    if ui::secondary_button(ui, "Select none").clicked() {
                        toggle_all = Some(false);
                    }
                });
            });
            ui.add_space(4.0);
            ui::search_field(ui, &mut self.filter, "Filter entries", 220.0);
            ui.add_space(6.0);

            if self.entries.is_empty() {
                ui::empty_state(ui, "folder-open", "The archive is empty", "This archive does not contain any entry.");
                return;
            }

            let query = self.filter.trim().to_lowercase();
            let rows: Vec<usize> = (0..self.entries.len())
                .filter(|i| query.is_empty() || self.entries[*i].name.to_lowercase().contains(&query))
                .collect();

            ui.horizontal(|ui| {
                ui.add_sized(egui::vec2(22.0, 16.0), egui::Label::new(RichText::new("").font(theme::font(11.0, "semibold"))));
                ui.label(RichText::new("Name").font(theme::font(11.0, "semibold")).color(p.faint));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_sized(egui::vec2(150.0, 16.0), egui::Label::new(RichText::new("Modified").font(theme::font(11.0, "semibold")).color(p.faint)));
                    ui.add_sized(egui::vec2(92.0, 16.0), egui::Label::new(RichText::new("Packed").font(theme::font(11.0, "semibold")).color(p.faint)));
                    ui.add_sized(egui::vec2(92.0, 16.0), egui::Label::new(RichText::new("Size").font(theme::font(11.0, "semibold")).color(p.faint)));
                });
            });
            ui::soft_separator(ui);

            egui::ScrollArea::vertical()
                .id_salt("archive_entries")
                .max_height(320.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for row in rows {
                        let entry = &self.entries[row];
                        let icon = if entry.is_dir { "folder" } else { "file-text" };
                        ui.horizontal(|ui| {
                            ui.add(egui::Checkbox::new(&mut self.selected[row], ""));
                            crate::icons::show(ui, icon, 14.0, if entry.is_dir { p.accent } else { p.muted });
                            let used = 22.0 + 16.0 + 92.0 + 92.0 + 150.0 + 90.0;
                            let room = (ui.available_width() - used).max(90.0);
                            let chars = ((room / 7.2) as usize).max(14);
                            let name = truncate_middle(&entry.name, chars);
                            let response = ui.add(egui::Label::new(RichText::new(name).color(p.text)).truncate());
                            response.on_hover_text(entry.name.as_str());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui::icon_button(ui, "eye", "Preview this entry").clicked() {
                                    preview_index = Some(row);
                                }
                                ui.add_sized(
                                    egui::vec2(150.0, 18.0),
                                    egui::Label::new(RichText::new(&entry.modified).font(theme::font(12.0, "medium")).color(p.muted)),
                                );
                                ui.add_sized(
                                    egui::vec2(92.0, 18.0),
                                    egui::Label::new(
                                        RichText::new(entry.compressed.map(format_bytes).unwrap_or_else(|| "-".to_string()))
                                            .font(theme::mono(12.0))
                                            .color(p.muted),
                                    ),
                                );
                                ui.add_sized(
                                    egui::vec2(92.0, 18.0),
                                    egui::Label::new(RichText::new(format_bytes(entry.size)).font(theme::mono(12.0)).color(p.text)),
                                );
                            });
                        });
                    }
                });
        });
        ui.add_space(8.0);

        if let Some(on) = toggle_all {
            for flag in self.selected.iter_mut() {
                *flag = on;
            }
        }
        if let Some(row) = preview_index {
            let index = self.entries[row].index;
            self.start_preview(index, ctx);
        }
    }

    fn preview_card(&mut self, ui: &mut Ui) {
        if self.preview.is_none() && self.preview_error.is_none() && !self.preview_job.is_running() {
            return;
        }
        ui::card(ui, |ui| {
            ui::card_title(ui, "Preview");
            ui.add_space(4.0);
            if self.preview_job.is_running() {
                ui.label(RichText::new("Reading entry...").color(palette().muted));
                return;
            }
            if let Some(error) = self.preview_error.clone() {
                ui.label(RichText::new(error).color(palette().danger));
                return;
            }
            if let Some(preview) = self.preview.as_ref() {
                ui.label(RichText::new(&preview.name).font(theme::font(13.0, "semibold")).color(palette().text));
                ui.label(
                    RichText::new(format!("{}", format_bytes(preview.size)))
                        .font(theme::font(12.0, "medium"))
                        .color(palette().muted),
                );
                ui.add_space(6.0);
                if preview.binary {
                    ui.label(RichText::new("This entry does not look like text, so it is not previewed.").color(palette().muted));
                } else {
                    let mut text = preview.text.clone();
                    egui::ScrollArea::both()
                        .id_salt("archive_preview")
                        .max_height(240.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut text)
                                    .font(theme::mono(12.0))
                                    .desired_width(f32::INFINITY)
                                    .interactive(false)
                                    .frame(false),
                            );
                        });
                    if preview.truncated {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("Preview truncated at {}.", format_bytes(PREVIEW_LIMIT)))
                                .font(theme::font(12.0, "medium"))
                                .color(palette().warning),
                        );
                    }
                    if ui::secondary_button(ui, "Copy text").clicked() {
                        ui::copy_text(ui, preview.text.clone());
                    }
                }
            }
        });
        ui.add_space(8.0);
    }

    fn sources_card(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Sources");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.sources.clear();
                    }
                    if ui::secondary_button(ui, "Add folder").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().set_title("Pick a folder to archive").pick_folder() {
                            if !self.sources.contains(&dir) {
                                self.sources.push(dir);
                            }
                        }
                    }
                    if ui::primary_button(ui, "Add files").clicked() {
                        if let Some(picked) = rfd::FileDialog::new().set_title("Pick files to archive").pick_files() {
                            for path in picked {
                                if !self.sources.contains(&path) {
                                    self.sources.push(path);
                                }
                            }
                        }
                    }
                });
            });
            ui.add_space(4.0);

            if self.sources.is_empty() {
                ui::empty_state(ui, "folder-plus", "No sources", "Pick the files and folders that should go into the new archive.");
                return;
            }

            let mut remove: Option<usize> = None;
            egui::ScrollArea::vertical()
                .id_salt("archive_sources")
                .max_height(180.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, path) in self.sources.iter().enumerate() {
                        let is_dir = path.is_dir();
                        ui.horizontal(|ui| {
                            crate::icons::show(ui, if is_dir { "folder" } else { "file-text" }, 14.0, if is_dir { p.accent } else { p.muted });
                            ui.label(RichText::new(file_name(path)).color(p.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui::icon_button(ui, "x", "Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                        ui.label(
                            RichText::new(truncate_middle(&path.to_string_lossy(), 70))
                                .font(theme::font(11.0, "medium"))
                                .color(p.faint),
                        );
                    }
                });
            if let Some(index) = remove {
                self.sources.remove(index);
            }
        });
        ui.add_space(8.0);
    }

    fn create_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let busy = self.create_channel.is_some();

        ui::card(ui, |ui| {
            ui::card_title(ui, "New archive");
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("Format").color(p.muted));
                for format in [Format::Zip, Format::Tar, Format::TarGz] {
                    ui.selectable_value(&mut self.create_format, format, format.name());
                }
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let enabled = self.create_format != Format::Tar;
                let level_text = level_label(self.create_level);
                ui.add_enabled_ui(enabled, |ui| {
                    ui.label(RichText::new("Compression level").color(p.muted));
                    ui.add(egui::Slider::new(&mut self.create_level, 0..=9).text(level_text));
                });
                if !enabled {
                    ui.label(RichText::new("Tar archives are stored uncompressed").font(theme::font(12.0, "medium")).color(p.faint));
                }
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let output = self
                    .output
                    .as_ref()
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_else(|| "No output file selected".to_string());
                ui.label(RichText::new("Output:").color(p.muted));
                ui.label(RichText::new(truncate_middle(&output, 46)).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Pick output file")).clicked() {
                        let extension = self.create_format.extension();
                        self.output = rfd::FileDialog::new()
                            .set_title("Save the archive as")
                            .set_file_name(format!("archive.{extension}"))
                            .add_filter(self.create_format.name(), &[extension])
                            .save_file();
                    }
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = self.output.is_some() && !self.sources.is_empty();
                if ui.add_enabled(!busy && ready, egui::Button::new("Create archive")).clicked() {
                    self.ask(Pending::Create, ctx);
                }
                if busy && ui::danger_button(ui, "Cancel").clicked() {
                    if let Some(progress) = self.create_progress.as_ref() {
                        progress.cancel.store(true, Ordering::Relaxed);
                    }
                }
                if let Some(output) = self.create_summary.as_ref().and_then(|s| s.output.clone()) {
                    if ui::secondary_button(ui, "Open folder").clicked() {
                        if let Some(parent) = output.parent() {
                            let _ = open::that_detached(parent);
                        }
                    }
                }
            });

            if let Some(progress) = self.create_progress.clone() {
                let elapsed = self.create_started.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
                let current = self.create_current.clone();
                draw_progress(ui, &progress, elapsed, &current);
            }

            if let Some(error) = self.create_error.clone() {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(p.danger));
            }

            if let Some(summary) = self.create_summary.as_ref() {
                ui.add_space(6.0);
                ui::soft_separator(ui);
                ui.add_space(6.0);
                draw_summary(ui, summary, "Archived");
                if let Some(output) = summary.output.as_ref() {
                    ui.label(
                        RichText::new(truncate_middle(&output.to_string_lossy(), 80))
                            .font(theme::font(11.0, "medium"))
                            .color(p.faint),
                    );
                }
            }
        });
        ui.add_space(8.0);
    }
}

fn level_label(level: u8) -> &'static str {
    match level {
        0 => "stored",
        1..=3 => "fast",
        4..=6 => "balanced",
        7..=8 => "high",
        _ => "maximum",
    }
}

fn draw_progress(ui: &mut Ui, progress: &Progress, elapsed: f64, current: &str) {
    let done = progress.bytes_done.load(Ordering::Relaxed) as f64;
    let total = progress.bytes_total.load(Ordering::Relaxed) as f64;
    let files_done = progress.files_done.load(Ordering::Relaxed);
    let files_total = progress.files_total.load(Ordering::Relaxed);
    let fraction = if total > 0.0 { (done / total) as f32 } else { 0.0 };
    let rate = if elapsed > 0.0 { done / elapsed } else { 0.0 };

    ui.add_space(6.0);
    ui::progress_bar(ui, fraction, palette().accent);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{} of {} entries  -  {}  -  {}",
                files_done,
                files_total,
                format_bytes(done as u64),
                crate::util::format_rate(rate)
            ))
            .font(theme::font(12.0, "medium"))
            .color(palette().muted),
        );
        if !current.is_empty() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(truncate_middle(current, 40)).font(theme::font(12.0, "medium")).color(palette().faint));
            });
        }
    });
}

fn draw_summary(ui: &mut Ui, summary: &Summary, verb: &str) {
    let p = palette();
    let color = if summary.errors.is_empty() { p.success } else { p.warning };
    ui.horizontal(|ui| {
        crate::icons::show(ui, if summary.errors.is_empty() { "circle-check" } else { "alert-triangle" }, 16.0, color);
        ui.label(
            RichText::new(format!(
                "{verb} {} entries ({}) in {:.2} s",
                summary.files,
                format_bytes(summary.bytes),
                summary.seconds
            ))
            .color(p.text),
        );
    });
    if summary.skipped > 0 {
        ui.label(
            RichText::new(format!("{} entries were rejected because they would escape the destination folder.", summary.skipped))
                .font(theme::font(12.0, "medium"))
                .color(p.warning),
        );
    }
    for error in summary.errors.iter().take(5) {
        ui.label(RichText::new(error).font(theme::font(12.0, "medium")).color(p.danger));
    }
}

fn folder_has_files(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => false,
    }
}

/// Reject absolute paths and any `..` component so entries cannot escape the destination.
fn safe_relative(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn detect_format(path: &Path) -> Result<Format, String> {
    let name = path.to_string_lossy().to_lowercase();
    if name.ends_with(".zip") {
        return Ok(Format::Zip);
    }
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return Ok(Format::TarGz);
    }
    if name.ends_with(".tar") {
        return Ok(Format::Tar);
    }

    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 4];
    let read = file.read(&mut magic).map_err(|e| e.to_string())?;
    if read >= 4 && magic[0] == b'P' && magic[1] == b'K' {
        return Ok(Format::Zip);
    }
    if read >= 2 && magic[0] == 0x1f && magic[1] == 0x8b {
        return Ok(Format::TarGz);
    }
    Ok(Format::Tar)
}

fn format_unix_time(seconds: u64) -> String {
    chrono::DateTime::from_timestamp(seconds as i64, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

fn format_zip_time(dt: zip::DateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

fn read_archive(path: &Path) -> Result<(Format, Vec<Entry>), String> {
    let format = detect_format(path)?;
    let entries = match format {
        Format::Zip => read_zip_entries(path)?,
        Format::Tar => read_tar_entries(path, false)?,
        Format::TarGz => read_tar_entries(path, true)?,
    };
    Ok((format, entries))
}

fn read_zip_entries(path: &Path) -> Result<Vec<Entry>, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        let is_dir = entry.is_dir() || name.ends_with('/');
        out.push(Entry {
            index,
            name,
            size: entry.size(),
            compressed: Some(entry.compressed_size()),
            modified: entry.last_modified().map(format_zip_time).unwrap_or_default(),
            is_dir,
        });
    }
    Ok(out)
}

fn read_tar_entries(path: &Path, gz: bool) -> Result<Vec<Entry>, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let reader: Box<dyn Read> = if gz {
        Box::new(flate2::read::GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut archive = tar::Archive::new(reader);
    let mut out = Vec::new();
    for (index, entry) in archive.entries().map_err(|e| e.to_string())?.enumerate() {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.path().map_err(|e| e.to_string())?.to_string_lossy().to_string();
        let is_dir = entry.header().entry_type().is_dir();
        let modified = format_unix_time(entry.header().mtime().unwrap_or(0));
        out.push(Entry { index, name, size: entry.size(), compressed: None, modified, is_dir });
    }
    Ok(out)
}

fn copy_with_progress<R: Read, W: Write>(reader: &mut R, writer: &mut W, progress: &Progress) -> io::Result<u64> {
    let mut buffer = vec![0u8; COPY_CHUNK];
    let mut total = 0u64;
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        writer.write_all(&buffer[..read])?;
        total += read as u64;
        progress.bytes_done.fetch_add(read as u64, Ordering::Relaxed);
    }
    Ok(total)
}

fn extract_zip(path: &Path, indices: &[usize], dest: &Path, progress: &Progress, tx: &Sender<Msg>) -> Summary {
    let mut summary = Summary::default();
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) => {
            summary.errors.push(e.to_string());
            return summary;
        }
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(e) => {
            summary.errors.push(e.to_string());
            return summary;
        }
    };

    for index in indices {
        if progress.cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return summary;
        }
        let mut entry = match archive.by_index(*index) {
            Ok(entry) => entry,
            Err(e) => {
                summary.errors.push(e.to_string());
                continue;
            }
        };
        let name = entry.name().to_string();
        let Some(relative) = safe_relative(&name) else {
            summary.skipped += 1;
            summary.errors.push(format!("Rejected entry that escapes the destination: {name}"));
            continue;
        };
        let target = dest.join(&relative);
        let _ = tx.send(Msg::Current(name.clone()));

        if entry.is_dir() {
            if let Err(e) = fs::create_dir_all(&target) {
                summary.errors.push(format!("{name}: {e}"));
            }
            progress.files_done.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                summary.errors.push(format!("{name}: {e}"));
                continue;
            }
        }
        let mut out = match fs::File::create(&target) {
            Ok(out) => out,
            Err(e) => {
                summary.errors.push(format!("{name}: {e}"));
                continue;
            }
        };
        match copy_with_progress(&mut entry, &mut out, progress) {
            Ok(written) => {
                summary.files += 1;
                summary.bytes += written;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                summary.cancelled = true;
                return summary;
            }
            Err(e) => summary.errors.push(format!("{name}: {e}")),
        }
        progress.files_done.fetch_add(1, Ordering::Relaxed);
    }
    summary
}

fn extract_tar(path: &Path, gz: bool, indices: &[usize], dest: &Path, progress: &Progress, tx: &Sender<Msg>) -> Summary {
    let mut summary = Summary::default();
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) => {
            summary.errors.push(e.to_string());
            return summary;
        }
    };
    let reader: Box<dyn Read> = if gz {
        Box::new(flate2::read::GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut archive = tar::Archive::new(reader);
    let entries = match archive.entries() {
        Ok(entries) => entries,
        Err(e) => {
            summary.errors.push(e.to_string());
            return summary;
        }
    };

    for (index, entry) in entries.enumerate() {
        if progress.cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return summary;
        }
        if !indices.contains(&index) {
            continue;
        }
        let mut entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                summary.errors.push(e.to_string());
                continue;
            }
        };
        let name = match entry.path() {
            Ok(path) => path.to_string_lossy().to_string(),
            Err(e) => {
                summary.errors.push(e.to_string());
                continue;
            }
        };
        let Some(relative) = safe_relative(&name) else {
            summary.skipped += 1;
            summary.errors.push(format!("Rejected entry that escapes the destination: {name}"));
            continue;
        };
        let target = dest.join(&relative);
        let _ = tx.send(Msg::Current(name.clone()));

        if entry.header().entry_type().is_dir() {
            if let Err(e) = fs::create_dir_all(&target) {
                summary.errors.push(format!("{name}: {e}"));
            }
            progress.files_done.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if !entry.header().entry_type().is_file() {
            summary.skipped += 1;
            summary.errors.push(format!("Skipped unsupported entry type: {name}"));
            continue;
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                summary.errors.push(format!("{name}: {e}"));
                continue;
            }
        }
        let mut out = match fs::File::create(&target) {
            Ok(out) => out,
            Err(e) => {
                summary.errors.push(format!("{name}: {e}"));
                continue;
            }
        };
        match copy_with_progress(&mut entry, &mut out, progress) {
            Ok(written) => {
                summary.files += 1;
                summary.bytes += written;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                summary.cancelled = true;
                return summary;
            }
            Err(e) => summary.errors.push(format!("{name}: {e}")),
        }
        progress.files_done.fetch_add(1, Ordering::Relaxed);
    }
    summary
}

fn read_preview(path: &Path, format: Format, index: usize) -> Result<Preview, String> {
    let mut buffer = Vec::new();
    let name;
    let size;

    match format {
        Format::Zip => {
            let file = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
            let entry = archive.by_index(index).map_err(|e| e.to_string())?;
            name = entry.name().to_string();
            size = entry.size();
            if entry.is_dir() {
                return Err("Folders cannot be previewed.".to_string());
            }
            let mut entry = entry;
            let mut limited = (&mut entry).take(PREVIEW_LIMIT);
            limited.read_to_end(&mut buffer).map_err(|e| e.to_string())?;
        }
        Format::Tar | Format::TarGz => {
            let file = fs::File::open(path).map_err(|e| e.to_string())?;
            let reader: Box<dyn Read> = if format == Format::TarGz {
                Box::new(flate2::read::GzDecoder::new(file))
            } else {
                Box::new(file)
            };
            let mut archive = tar::Archive::new(reader);
            let mut found: Option<(String, u64)> = None;
            for (i, entry) in archive.entries().map_err(|e| e.to_string())?.enumerate() {
                if i != index {
                    continue;
                }
                let mut entry = entry.map_err(|e| e.to_string())?;
                let entry_name = entry.path().map_err(|e| e.to_string())?.to_string_lossy().to_string();
                if entry.header().entry_type().is_dir() {
                    return Err("Folders cannot be previewed.".to_string());
                }
                let entry_size = entry.size();
                let mut limited = (&mut entry).take(PREVIEW_LIMIT);
                limited.read_to_end(&mut buffer).map_err(|e| e.to_string())?;
                found = Some((entry_name, entry_size));
                break;
            }
            let (entry_name, entry_size) = found.ok_or_else(|| "The entry is no longer in the archive.".to_string())?;
            name = entry_name;
            size = entry_size;
        }
    }

    let truncated = size > buffer.len() as u64;
    let binary = !looks_like_text(&buffer);
    let text = String::from_utf8_lossy(&buffer).to_string();
    Ok(Preview { name, size, text, truncated, binary })
}

fn looks_like_text(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    let sample = &bytes[..bytes.len().min(4096)];
    if sample.contains(&0) {
        return false;
    }
    if std::str::from_utf8(sample).is_ok() {
        return true;
    }
    let control = sample
        .iter()
        .filter(|b| **b < 0x09 || (**b > 0x0d && **b < 0x20))
        .count();
    control * 100 / sample.len().max(1) < 2
}

/// Expand the picked sources into a flat list of archive members.
fn plan_sources(sources: &[PathBuf]) -> Vec<Source> {
    let mut plan = Vec::new();
    for source in sources {
        let Ok(meta) = fs::metadata(source) else {
            continue;
        };
        if meta.is_dir() {
            let base = file_name(source);
            plan.push(Source { path: source.clone(), name: base.clone(), is_dir: true, size: 0 });
            walk_dir(source, &base, &mut plan, 0);
        } else if meta.is_file() {
            plan.push(Source { path: source.clone(), name: file_name(source), is_dir: false, size: meta.len() });
        }
    }
    plan
}

fn walk_dir(root: &Path, prefix: &str, out: &mut Vec<Source>, depth: usize) {
    if depth > 24 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = format!("{prefix}/{}", entry.file_name().to_string_lossy().replace('\\', "/"));
        if meta.is_dir() {
            out.push(Source { path: path.clone(), name: name.clone(), is_dir: true, size: 0 });
            walk_dir(&path, &name, out, depth + 1);
        } else if meta.is_file() {
            out.push(Source { path, name, is_dir: false, size: meta.len() });
        }
    }
}

fn create_archive(plan: &[Source], output: &Path, format: Format, level: u8, progress: &Progress, tx: &Sender<Msg>) -> Result<Summary, String> {
    let mut summary = Summary::default();
    let file = fs::File::create(output).map_err(|e| e.to_string())?;

    match format {
        Format::Zip => {
            let mut writer = zip::ZipWriter::new(file);
            let options = if level == 0 {
                zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)
            } else {
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .compression_level(Some(level as i64))
            };
            for item in plan {
                if progress.cancel.load(Ordering::Relaxed) {
                    return Err("cancelled".to_string());
                }
                let _ = tx.send(Msg::Current(item.name.clone()));
                if item.is_dir {
                    writer.add_directory(item.name.clone(), options).map_err(|e| e.to_string())?;
                } else {
                    writer.start_file(item.name.clone(), options).map_err(|e| e.to_string())?;
                    let mut input = fs::File::open(&item.path).map_err(|e| e.to_string())?;
                    match copy_with_progress(&mut input, &mut writer, progress) {
                        Ok(written) => {
                            summary.files += 1;
                            summary.bytes += written;
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err("cancelled".to_string()),
                        Err(e) => return Err(e.to_string()),
                    }
                }
                progress.files_done.fetch_add(1, Ordering::Relaxed);
            }
            writer.finish().map_err(|e| e.to_string())?;
        }
        Format::Tar => {
            let mut builder = tar::Builder::new(file);
            append_tar(&mut builder, plan, progress, tx, &mut summary)?;
            builder.into_inner().map_err(|e| e.to_string())?;
        }
        Format::TarGz => {
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::new(level as u32));
            let mut builder = tar::Builder::new(encoder);
            append_tar(&mut builder, plan, progress, tx, &mut summary)?;
            let encoder = builder.into_inner().map_err(|e| e.to_string())?;
            encoder.finish().map_err(|e| e.to_string())?;
        }
    }
    Ok(summary)
}

fn append_tar<W: Write>(builder: &mut tar::Builder<W>, plan: &[Source], progress: &Progress, tx: &Sender<Msg>, summary: &mut Summary) -> Result<(), String> {
    for item in plan {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let _ = tx.send(Msg::Current(item.name.clone()));
        if item.is_dir {
            builder.append_dir(&item.name, &item.path).map_err(|e| e.to_string())?;
        } else {
            builder.append_path_with_name(&item.path, &item.name).map_err(|e| e.to_string())?;
            summary.files += 1;
            summary.bytes += item.size;
            progress.bytes_done.fetch_add(item.size, Ordering::Relaxed);
        }
        progress.files_done.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ArchiveManager::default()));
}
