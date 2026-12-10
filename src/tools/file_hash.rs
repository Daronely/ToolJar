//! File Hash tool.
//!
//! Computes MD5, SHA-1, SHA-256, SHA-512, BLAKE3 and CRC32 digests for one or
//! many files on a background thread, compares them against an expected value
//! and can verify a pasted list of `filename hash` lines.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Ui};
use sha2::Digest;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{file_name, format_bytes, format_rate, truncate_middle};

/// Read buffer used while hashing.
const CHUNK: usize = 1024 * 1024;

/// Hashes supported by the tool.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Sha512,
    Blake3,
    Crc32,
}

impl Algorithm {
    const ALL: [Algorithm; 6] = [
        Algorithm::Md5,
        Algorithm::Sha1,
        Algorithm::Sha256,
        Algorithm::Sha512,
        Algorithm::Blake3,
        Algorithm::Crc32,
    ];

    fn name(self) -> &'static str {
        match self {
            Algorithm::Md5 => "MD5",
            Algorithm::Sha1 => "SHA-1",
            Algorithm::Sha256 => "SHA-256",
            Algorithm::Sha512 => "SHA-512",
            Algorithm::Blake3 => "BLAKE3",
            Algorithm::Crc32 => "CRC32",
        }
    }

    /// Length of the hexadecimal digest.
    fn hex_len(self) -> usize {
        match self {
            Algorithm::Md5 => 32,
            Algorithm::Sha1 => 40,
            Algorithm::Sha256 => 64,
            Algorithm::Sha512 => 128,
            Algorithm::Blake3 => 64,
            Algorithm::Crc32 => 8,
        }
    }
}

/// Set of hashers selected by the user, updated in one pass over the file.
struct Hashers {
    md5: Option<md5::Md5>,
    sha1: Option<sha1::Sha1>,
    sha256: Option<sha2::Sha256>,
    sha512: Option<sha2::Sha512>,
    blake3: Option<blake3::Hasher>,
    crc32: Option<crc32fast::Hasher>,
}

impl Hashers {
    fn new(algs: &[Algorithm]) -> Self {
        let has = |a: Algorithm| algs.contains(&a);
        Self {
            md5: has(Algorithm::Md5).then(md5::Md5::new),
            sha1: has(Algorithm::Sha1).then(sha1::Sha1::new),
            sha256: has(Algorithm::Sha256).then(sha2::Sha256::new),
            sha512: has(Algorithm::Sha512).then(sha2::Sha512::new),
            blake3: has(Algorithm::Blake3).then(blake3::Hasher::new),
            crc32: has(Algorithm::Crc32).then(crc32fast::Hasher::new),
        }
    }

    fn update(&mut self, buf: &[u8]) {
        if let Some(h) = self.md5.as_mut() {
            h.update(buf);
        }
        if let Some(h) = self.sha1.as_mut() {
            h.update(buf);
        }
        if let Some(h) = self.sha256.as_mut() {
            h.update(buf);
        }
        if let Some(h) = self.sha512.as_mut() {
            h.update(buf);
        }
        if let Some(h) = self.blake3.as_mut() {
            h.update(buf);
        }
        if let Some(h) = self.crc32.as_mut() {
            h.update(buf);
        }
    }

    fn finish(self) -> Vec<(Algorithm, String)> {
        let mut out: Vec<(Algorithm, String)> = Vec::new();
        if let Some(h) = self.md5 {
            out.push((Algorithm::Md5, hex::encode(h.finalize())));
        }
        if let Some(h) = self.sha1 {
            out.push((Algorithm::Sha1, hex::encode(h.finalize())));
        }
        if let Some(h) = self.sha256 {
            out.push((Algorithm::Sha256, hex::encode(h.finalize())));
        }
        if let Some(h) = self.sha512 {
            out.push((Algorithm::Sha512, hex::encode(h.finalize())));
        }
        if let Some(h) = self.blake3 {
            out.push((Algorithm::Blake3, h.finalize().to_hex().to_string()));
        }
        if let Some(h) = self.crc32 {
            out.push((Algorithm::Crc32, format!("{:08x}", h.finalize())));
        }
        out
    }
}

/// Shared progress counters written by the worker and read by the UI.
#[derive(Default)]
struct Progress {
    bytes_done: AtomicU64,
    bytes_total: AtomicU64,
    files_done: AtomicUsize,
    files_total: AtomicUsize,
    cancel: AtomicBool,
}

/// Result of hashing a single file.
struct FileResult {
    path: PathBuf,
    size: u64,
    digests: Vec<(Algorithm, String)>,
    error: Option<String>,
    seconds: f64,
}

/// Outcome of one verification line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VerifyStatus {
    Match,
    Mismatch,
    Missing,
    Failed,
}

struct VerifyRow {
    name: String,
    expected: String,
    actual: String,
    algorithm: String,
    status: VerifyStatus,
    detail: String,
}

/// One parsed line of a checksum list.
struct VerifyLine {
    name: String,
    expected: String,
}

enum Msg {
    File(FileResult),
    Verify(VerifyRow),
    Done,
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Hash,
    Verify,
}

pub struct FileHash {
    mode: Mode,
    files: Vec<PathBuf>,
    algorithms: [bool; 6],
    results: Vec<FileResult>,
    expected: String,
    verify_text: String,
    verify_base: Option<PathBuf>,
    verify_rows: Vec<VerifyRow>,
    running: bool,
    running_verify: bool,
    started: Option<Instant>,
    progress: Option<Arc<Progress>>,
    channel: Option<Channel<Msg>>,
    error: Option<String>,
}

impl Default for FileHash {
    fn default() -> Self {
        Self {
            mode: Mode::Hash,
            files: Vec::new(),
            algorithms: [true, true, true, false, false, false],
            results: Vec::new(),
            expected: String::new(),
            verify_text: String::new(),
            verify_base: None,
            verify_rows: Vec::new(),
            running: false,
            running_verify: false,
            started: None,
            progress: None,
            channel: None,
            error: None,
        }
    }
}

impl Tool for FileHash {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("file-hash", "File Hash", "Compute and verify file checksums", "hash", Tab::Files)
            .with_keywords(&["md5", "sha256", "sha1", "crc32", "checksum", "blake3"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.poll();

        if self.running {
            ctx.egui.request_repaint_after(Duration::from_millis(120));
        }

        ui::scroll_area(ui, "file_hash_scroll", |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.mode, Mode::Hash, "Hash files");
                ui.selectable_value(&mut self.mode, Mode::Verify, "Verify list");
            });
            ui.add_space(6.0);

            if self.mode == Mode::Hash {
                self.files_card(ui, ctx);
                self.algorithm_card(ui);
                self.expected_card(ui);
            } else {
                self.verify_input_card(ui, ctx);
            }

            self.action_card(ui, ctx);

            if let Some(error) = self.error.clone() {
                ui.add_space(6.0);
                ui::card(ui, |ui| {
                    ui.label(RichText::new(error).color(palette().danger));
                });
            }

            if self.mode == Mode::Hash {
                self.results_card(ui, ctx);
            } else {
                self.verify_results_card(ui);
            }
        });
    }
}

impl FileHash {
    fn selected_algorithms(&self) -> Vec<Algorithm> {
        Algorithm::ALL
            .iter()
            .enumerate()
            .filter(|(i, _)| self.algorithms[*i])
            .map(|(_, a)| *a)
            .collect()
    }

    fn poll(&mut self) {
        let mut finished = false;
        if let Some(channel) = self.channel.as_mut() {
            for msg in channel.drain() {
                match msg {
                    Msg::File(result) => self.results.push(result),
                    Msg::Verify(row) => self.verify_rows.push(row),
                    Msg::Done | Msg::Cancelled => finished = true,
                }
            }
            if channel.is_finished() {
                finished = true;
            }
        }
        if finished {
            self.channel = None;
            self.running = false;
            self.running_verify = false;
            self.progress = None;
            self.started = None;
        }
    }

    fn start_hash(&mut self, ctx: &mut ToolCtx) {
        let algs = self.selected_algorithms();
        if self.files.is_empty() || algs.is_empty() {
            return;
        }
        self.results.clear();
        self.error = None;
        let progress = Arc::new(Progress::default());
        let (tx, channel) = Channel::new();
        let files = self.files.clone();
        let worker_progress = progress.clone();
        let egui_ctx = ctx.egui.clone();
        std::thread::spawn(move || {
            run_hash(files, algs, worker_progress, tx);
            egui_ctx.request_repaint();
        });
        self.channel = Some(channel);
        self.progress = Some(progress);
        self.started = Some(Instant::now());
        self.running = true;
        self.running_verify = false;
    }

    fn start_verify(&mut self, ctx: &mut ToolCtx) {
        let lines = parse_verify_lines(&self.verify_text);
        if lines.is_empty() {
            self.error = Some("Paste at least one line that contains a file name and a hash.".to_string());
            return;
        }
        self.verify_rows.clear();
        self.error = None;
        let progress = Arc::new(Progress::default());
        let (tx, channel) = Channel::new();
        let files = self.files.clone();
        let base = self.verify_base.clone();
        let worker_progress = progress.clone();
        let egui_ctx = ctx.egui.clone();
        std::thread::spawn(move || {
            run_verify(lines, base, files, worker_progress, tx);
            egui_ctx.request_repaint();
        });
        self.channel = Some(channel);
        self.progress = Some(progress);
        self.started = Some(Instant::now());
        self.running = true;
        self.running_verify = true;
    }

    fn files_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Files");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.files.clear();
                        self.results.clear();
                    }
                    if ui::secondary_button(ui, "Add folder").clicked() {
                        if let Some(dir) = rfd::FileDialog::new().set_title("Pick a folder").pick_folder() {
                            let mut found = Vec::new();
                            collect_files(&dir, &mut found, 0);
                            found.sort();
                            for path in found {
                                if !self.files.contains(&path) {
                                    self.files.push(path);
                                }
                            }
                        }
                    }
                    if ui::primary_button(ui, "Add files").clicked() {
                        if let Some(picked) = rfd::FileDialog::new().set_title("Pick files to hash").pick_files() {
                            for path in picked {
                                if !self.files.contains(&path) {
                                    self.files.push(path);
                                }
                            }
                        }
                    }
                });
            });
            ui.add_space(4.0);

            if self.files.is_empty() {
                ui::empty_state(ui, "file-text", "No files selected", "Pick one or more files to compute their checksums.");
                return;
            }

            let mut remove: Option<usize> = None;
            egui::ScrollArea::vertical()
                .id_salt("file_hash_files")
                .max_height(150.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (index, path) in self.files.iter().enumerate() {
                        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                        ui.horizontal(|ui| {
                            crate::icons::show(ui, "file-text", 14.0, palette().muted);
                            ui.label(RichText::new(file_name(path)).color(palette().text));
                            ui.label(RichText::new(format_bytes(size)).font(theme::font(12.0, "medium")).color(palette().muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui::icon_button(ui, "x", "Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                        ui.label(
                            RichText::new(truncate_middle(&path.to_string_lossy(), 70))
                                .font(theme::font(11.0, "medium"))
                                .color(palette().faint),
                        );
                    }
                });
            if let Some(index) = remove {
                self.files.remove(index);
            }
            let _ = ctx;
        });
        ui.add_space(8.0);
    }

    fn algorithm_card(&mut self, ui: &mut Ui) {
        ui::card(ui, |ui| {
            ui::card_title(ui, "Algorithms");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (index, alg) in Algorithm::ALL.iter().enumerate() {
                    ui.checkbox(&mut self.algorithms[index], alg.name());
                }
            });
        });
        ui.add_space(8.0);
    }

    fn expected_card(&mut self, ui: &mut Ui) {
        ui::card(ui, |ui| {
            ui::card_title(ui, "Compare with an expected hash");
            ui.add_space(4.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.expected)
                    .hint_text("Paste a hash to highlight matches and mismatches")
                    .desired_width(ui.available_width())
                    .font(theme::mono(12.0)),
            );
            let expected = self.expected.trim().to_lowercase();
            if !expected.is_empty() {
                let names: Vec<&str> = Algorithm::ALL
                    .iter()
                    .filter(|a| a.hex_len() == expected.len())
                    .map(|a| a.name())
                    .collect();
                if names.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Length does not match any supported digest (8, 32, 40, 64 or 128 hex characters).")
                            .font(theme::font(12.0, "medium"))
                            .color(palette().warning),
                    );
                } else {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Compared against: {}", names.join(", ")))
                            .font(theme::font(12.0, "medium"))
                            .color(palette().muted),
                    );
                }
            }
        });
        ui.add_space(8.0);
    }

    fn verify_input_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui::card_title(ui, "Checksum list");
            ui.add_space(4.0);
            ui.label(
                RichText::new("Paste one line per file. Supported layouts: \"name hash\", \"hash name\", \"hash *name\" and \"MD5 (name) = hash\".")
                    .font(theme::font(12.0, "medium"))
                    .color(palette().muted),
            );
            ui.add_space(6.0);
            ui::code_editor(ui, "file_hash_verify", &mut self.verify_text, 150.0);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let base = self
                    .verify_base
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "No folder selected".to_string());
                ui.label(RichText::new("Base folder:").color(palette().muted));
                ui.label(RichText::new(truncate_middle(&base, 48)).color(palette().text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Pick folder").clicked() {
                        self.verify_base = rfd::FileDialog::new().set_title("Pick the folder that holds the files").pick_folder();
                    }
                });
            });
            ui.label(
                RichText::new("Files picked on the Hash files tab are also used to resolve names.")
                    .font(theme::font(12.0, "medium"))
                    .color(palette().faint),
            );
            let _ = ctx;
        });
        ui.add_space(8.0);
    }

    fn action_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                let busy = self.running;
                if self.mode == Mode::Hash {
                    let ready = !self.files.is_empty() && !self.selected_algorithms().is_empty();
                    if ui.add_enabled(!busy && ready, egui::Button::new("Compute hashes")).clicked() {
                        self.start_hash(ctx);
                    }
                } else {
                    let ready = !self.verify_text.trim().is_empty();
                    if ui.add_enabled(!busy && ready, egui::Button::new("Verify list")).clicked() {
                        self.start_verify(ctx);
                    }
                }
                if busy {
                    if ui::danger_button(ui, "Cancel").clicked() {
                        if let Some(progress) = self.progress.as_ref() {
                            progress.cancel.store(true, Ordering::Relaxed);
                        }
                    }
                }
                if let Some(progress) = self.progress.clone() {
                    let done = progress.bytes_done.load(Ordering::Relaxed) as f64;
                    let total = progress.bytes_total.load(Ordering::Relaxed) as f64;
                    let files_done = progress.files_done.load(Ordering::Relaxed);
                    let files_total = progress.files_total.load(Ordering::Relaxed);
                    let elapsed = self.started.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
                    let rate = if elapsed > 0.0 { done / elapsed } else { 0.0 };
                    let fraction = if total > 0.0 { (done / total) as f32 } else { 0.0 };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} of {} files  -  {}  -  {}", files_done, files_total, format_bytes(done as u64), format_rate(rate)))
                                .font(theme::font(12.0, "medium"))
                                .color(palette().muted),
                        );
                        let width = (ui.available_width() - 12.0).clamp(60.0, 260.0);
                        ui.allocate_ui_with_layout(egui::vec2(width, 20.0), Layout::left_to_right(Align::Center), |ui| {
                            ui::progress_bar(ui, fraction, palette().accent);
                        });
                    });
                }
            });
        });
        ui.add_space(8.0);
    }

    fn results_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if self.results.is_empty() {
            return;
        }
        let expected = self.expected.trim().to_lowercase();
        let mut copy_all: Option<String> = None;

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Digests");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Export JSON").clicked() {
                        export(ctx, "hashes.json", &export_json(&self.results), "json");
                    }
                    if ui::secondary_button(ui, "Export text").clicked() {
                        export(ctx, "hashes.txt", &export_text(&self.results), "txt");
                    }
                    if ui::secondary_button(ui, "Copy all").clicked() {
                        copy_all = Some(export_text(&self.results));
                    }
                });
            });
            ui.add_space(6.0);

            for result in self.results.iter() {
                ui.horizontal(|ui| {
                    crate::icons::show(ui, "file-text", 15.0, palette().accent);
                    ui.label(RichText::new(file_name(&result.path)).font(theme::font(13.0, "semibold")).color(palette().text));
                    ui.label(
                        RichText::new(format!("{}  -  {}", format_bytes(result.size), format_rate(if result.seconds > 0.0 { result.size as f64 / result.seconds } else { 0.0 })))
                            .font(theme::font(12.0, "medium"))
                            .color(palette().muted),
                    );
                });
                ui.label(
                    RichText::new(truncate_middle(&result.path.to_string_lossy(), 80))
                        .font(theme::font(11.0, "medium"))
                        .color(palette().faint),
                );
                ui.add_space(4.0);

                if let Some(error) = result.error.as_ref() {
                    ui.label(RichText::new(format!("Error: {error}")).color(palette().danger));
                } else {
                    for (alg, value) in result.digests.iter() {
                        let color = if expected.is_empty() || expected.len() != value.len() {
                            palette().text
                        } else if *value == expected {
                            palette().success
                        } else {
                            palette().danger
                        };
                        ui.horizontal(|ui| {
                            ui.add_sized(egui::vec2(62.0, 18.0), egui::Label::new(RichText::new(alg.name()).font(theme::font(12.0, "semibold")).color(palette().muted)));
                            let room = (ui.available_width() - 44.0).max(60.0);
                            let chars = ((room / 7.4) as usize).max(12);
                            ui.label(RichText::new(truncate_middle(value, chars)).font(theme::mono(12.0)).color(color))
                                .on_hover_text(value.as_str());
                            if !expected.is_empty() && expected.len() == value.len() {
                                let (icon, tint) = if *value == expected {
                                    ("circle-check", palette().success)
                                } else {
                                    ("alert-circle", palette().danger)
                                };
                                crate::icons::show(ui, icon, 14.0, tint);
                            }
                            ui::copy_button(ui, value);
                        });
                    }
                }
                ui.add_space(6.0);
                ui::soft_separator(ui);
                ui.add_space(6.0);
            }
        });

        if let Some(text) = copy_all {
            ui::copy_text(ui, text);
            ctx.toasts.success("Digests copied to the clipboard");
        }
    }

    fn verify_results_card(&mut self, ui: &mut Ui) {
        if self.verify_rows.is_empty() {
            return;
        }
        let p = palette();
        let matched = self.verify_rows.iter().filter(|r| r.status == VerifyStatus::Match).count();
        let total = self.verify_rows.len();

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Verification");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let color = if matched == total { p.success } else { p.warning };
                    ui::badge(ui, &format!("{matched} of {total} match"), color);
                });
            });
            ui.add_space(6.0);

            egui::Grid::new("file_hash_verify_grid")
                .num_columns(4)
                .spacing(egui::vec2(10.0, 4.0))
                .show(ui, |ui| {
                    ui.label(RichText::new("File").font(theme::font(11.0, "semibold")).color(p.faint));
                    ui.label(RichText::new("Algorithm").font(theme::font(11.0, "semibold")).color(p.faint));
                    ui.label(RichText::new("Expected").font(theme::font(11.0, "semibold")).color(p.faint));
                    ui.label(RichText::new("Status").font(theme::font(11.0, "semibold")).color(p.faint));
                    ui.end_row();

                    for row in self.verify_rows.iter() {
                        ui.label(RichText::new(truncate_middle(&row.name, 34)).color(p.text)).on_hover_text(row.name.as_str());
                        ui.label(RichText::new(&row.algorithm).font(theme::font(12.0, "medium")).color(p.muted));
                        ui.label(RichText::new(truncate_middle(&row.expected, 24)).font(theme::mono(11.0)).color(p.muted))
                            .on_hover_text(row.expected.as_str());
                        let (label, color) = match row.status {
                            VerifyStatus::Match => ("Match", p.success),
                            VerifyStatus::Mismatch => ("Mismatch", p.danger),
                            VerifyStatus::Missing => ("File not found", p.warning),
                            VerifyStatus::Failed => ("Error", p.danger),
                        };
                        ui.horizontal(|ui| {
                            ui::badge(ui, label, color);
                            if !row.detail.is_empty() {
                                ui.label(RichText::new(truncate_middle(&row.detail, 30)).font(theme::font(11.0, "medium")).color(p.faint))
                                    .on_hover_text(row.detail.as_str());
                            }
                        })
                        .response
                        .on_hover_text(if row.actual.is_empty() {
                            "No hash was computed".to_string()
                        } else {
                            format!("Computed: {}", row.actual)
                        });
                        ui.end_row();
                    }
                });
        });
    }
}

/// Write `text` to a file the user picks.
fn export(ctx: &mut ToolCtx, suggested: &str, text: &str, extension: &str) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Export hashes")
        .set_file_name(suggested)
        .add_filter(extension.to_uppercase().as_str(), &[extension])
        .save_file()
    else {
        return;
    };
    match std::fs::write(&path, text) {
        Ok(()) => ctx.toasts.success(format!("Saved {}", file_name(&path))),
        Err(e) => ctx.toasts.error(format!("Could not save the file: {e}")),
    }
}

fn export_text(results: &[FileResult]) -> String {
    let mut out = String::new();
    for result in results {
        if let Some(error) = result.error.as_ref() {
            out.push_str(&format!("# {}: {}\n", result.path.to_string_lossy(), error));
            continue;
        }
        for (alg, value) in result.digests.iter() {
            out.push_str(&format!("{}  {}  {}\n", alg.name(), value, result.path.to_string_lossy()));
        }
    }
    out
}

fn export_json(results: &[FileResult]) -> String {
    let items: Vec<serde_json::Value> = results
        .iter()
        .map(|result| {
            let mut entry = serde_json::Map::new();
            entry.insert("file".to_string(), serde_json::Value::String(result.path.to_string_lossy().to_string()));
            entry.insert("size".to_string(), serde_json::Value::from(result.size));
            if let Some(error) = result.error.as_ref() {
                entry.insert("error".to_string(), serde_json::Value::String(error.clone()));
            } else {
                let mut hashes = serde_json::Map::new();
                for (alg, value) in result.digests.iter() {
                    hashes.insert(alg.name().to_string(), serde_json::Value::String(value.clone()));
                }
                entry.insert("hashes".to_string(), serde_json::Value::Object(hashes));
            }
            serde_json::Value::Object(entry)
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::Value::Array(items)).unwrap_or_else(|_| "[]".to_string())
}

/// Collect regular files below `dir`, with a depth limit so symlink loops cannot hang us.
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 16 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            collect_files(&path, out, depth + 1);
        } else if meta.is_file() {
            out.push(path);
        }
    }
}

fn hash_file(path: &Path, algs: &[Algorithm], progress: &Progress) -> Result<(Vec<(Algorithm, String)>, u64, f64), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut reader = std::io::BufReader::with_capacity(CHUNK, file);
    let mut buffer = vec![0u8; CHUNK];
    let mut hashers = Hashers::new(algs);
    let mut total = 0u64;
    let started = Instant::now();
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let read = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hashers.update(&buffer[..read]);
        total += read as u64;
        progress.bytes_done.fetch_add(read as u64, Ordering::Relaxed);
    }
    Ok((hashers.finish(), total, started.elapsed().as_secs_f64()))
}

fn run_hash(files: Vec<PathBuf>, algs: Vec<Algorithm>, progress: Arc<Progress>, tx: Sender<Msg>) {
    let total: u64 = files.iter().map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum();
    progress.bytes_total.store(total, Ordering::Relaxed);
    progress.files_total.store(files.len(), Ordering::Relaxed);

    for path in files {
        if progress.cancel.load(Ordering::Relaxed) {
            let _ = tx.send(Msg::Cancelled);
            return;
        }
        let result = match hash_file(&path, &algs, &progress) {
            Ok((digests, size, seconds)) => FileResult { path, size, digests, error: None, seconds },
            Err(e) if e == "cancelled" => {
                let _ = tx.send(Msg::Cancelled);
                return;
            }
            Err(e) => FileResult { path, size: 0, digests: Vec::new(), error: Some(e), seconds: 0.0 },
        };
        progress.files_done.fetch_add(1, Ordering::Relaxed);
        if tx.send(Msg::File(result)).is_err() {
            return;
        }
    }
    let _ = tx.send(Msg::Done);
}

fn run_verify(lines: Vec<VerifyLine>, base: Option<PathBuf>, files: Vec<PathBuf>, progress: Arc<Progress>, tx: Sender<Msg>) {
    progress.files_total.store(lines.len(), Ordering::Relaxed);
    for line in lines {
        if progress.cancel.load(Ordering::Relaxed) {
            let _ = tx.send(Msg::Cancelled);
            return;
        }
        let row = verify_one(&line, base.as_deref(), &files, &progress);
        progress.files_done.fetch_add(1, Ordering::Relaxed);
        if tx.send(Msg::Verify(row)).is_err() {
            return;
        }
    }
    let _ = tx.send(Msg::Done);
}

fn verify_one(line: &VerifyLine, base: Option<&Path>, files: &[PathBuf], progress: &Progress) -> VerifyRow {
    let Some(path) = resolve_verify_path(&line.name, base, files) else {
        return VerifyRow {
            name: line.name.clone(),
            expected: line.expected.clone(),
            actual: String::new(),
            algorithm: String::new(),
            status: VerifyStatus::Missing,
            detail: "No file with this name was found".to_string(),
        };
    };

    let expected = line.expected.to_lowercase();
    let mut algs: Vec<Algorithm> = Algorithm::ALL.iter().copied().filter(|a| a.hex_len() == expected.len()).collect();
    if algs.is_empty() {
        algs = Algorithm::ALL.to_vec();
    }

    match hash_file(&path, &algs, progress) {
        Ok((digests, _, _)) => {
            if let Some((alg, value)) = digests.iter().find(|(_, value)| *value == expected) {
                return VerifyRow {
                    name: line.name.clone(),
                    expected: line.expected.clone(),
                    actual: value.clone(),
                    algorithm: alg.name().to_string(),
                    status: VerifyStatus::Match,
                    detail: String::new(),
                };
            }
            let (alg, value) = digests.first().cloned().unwrap_or((Algorithm::Md5, String::new()));
            VerifyRow {
                name: line.name.clone(),
                expected: line.expected.clone(),
                actual: value.clone(),
                algorithm: alg.name().to_string(),
                status: VerifyStatus::Mismatch,
                detail: format!("computed {}", value),
            }
        }
        Err(e) if e == "cancelled" => VerifyRow {
            name: line.name.clone(),
            expected: line.expected.clone(),
            actual: String::new(),
            algorithm: String::new(),
            status: VerifyStatus::Failed,
            detail: "Cancelled".to_string(),
        },
        Err(e) => VerifyRow {
            name: line.name.clone(),
            expected: line.expected.clone(),
            actual: String::new(),
            algorithm: String::new(),
            status: VerifyStatus::Failed,
            detail: e,
        },
    }
}

fn resolve_verify_path(name: &str, base: Option<&Path>, files: &[PathBuf]) -> Option<PathBuf> {
    let direct = PathBuf::from(name);
    if direct.is_file() {
        return Some(direct);
    }
    if let Some(base) = base {
        let joined = base.join(name);
        if joined.is_file() {
            return Some(joined);
        }
        let joined = base.join(Path::new(name).file_name()?);
        if joined.is_file() {
            return Some(joined);
        }
    }
    let wanted = Path::new(name).file_name()?.to_string_lossy().to_lowercase();
    files
        .iter()
        .find(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()) == Some(wanted.clone()))
        .cloned()
}

/// Parse checksum list lines in the common `md5sum`, `sha256sum` and BSD layouts.
fn parse_verify_lines(text: &str) -> Vec<VerifyLine> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        // BSD layout: "MD5 (file name) = hash"
        if let (Some(open), Some(close)) = (line.find('('), line.rfind(')')) {
            if open < close {
                let name = line[open + 1..close].trim().to_string();
                let rest = line[close + 1..].trim().trim_start_matches('=').trim();
                if is_hash(rest) && !name.is_empty() {
                    out.push(VerifyLine { name, expected: rest.to_lowercase() });
                    continue;
                }
            }
        }

        // GNU layout: "hash  name" or "hash *name"; some tools write "name  hash".
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 2 {
            continue;
        }
        let first_is_hash = is_hash(tokens[0]);
        let last_is_hash = is_hash(tokens[tokens.len() - 1]);
        let (hash, name) = if first_is_hash && !last_is_hash {
            (tokens[0], tokens[1..].join(" "))
        } else if last_is_hash && !first_is_hash {
            (tokens[tokens.len() - 1], tokens[..tokens.len() - 1].join(" "))
        } else if first_is_hash {
            (tokens[0], tokens[1..].join(" "))
        } else {
            continue;
        };
        let name = name.trim_start_matches('*').trim().to_string();
        if name.is_empty() {
            continue;
        }
        out.push(VerifyLine { name, expected: hash.to_lowercase() });
    }
    out
}

fn is_hash(token: &str) -> bool {
    let len = token.len();
    (len == 8 || len == 32 || len == 40 || len == 64 || len == 128)
        && token.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(FileHash::default()));
}
