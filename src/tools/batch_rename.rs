//! Batch Rename tool.
//!
//! Loads the files of a folder, applies a chain of rename rules live
//! (find/replace, prefix/suffix, case conversion, numbering and a template)
//! and shows a preview table with original name, new name and status. The
//! rename itself runs on a background thread in two phases so files that swap
//! names cannot clobber each other, and every batch is kept in an undo log
//! that can restore the previous names in the same session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use egui::{RichText, Ui};
use regex::Regex;

use chrono::TimeZone;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util;

const MAX_ROWS: usize = 500;

// ------------------------------------------------------------------ enums

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum CaseMode {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
    Snake,
    Kebab,
}

impl CaseMode {
    const ALL: [CaseMode; 6] = [
        CaseMode::Keep,
        CaseMode::Lower,
        CaseMode::Upper,
        CaseMode::Title,
        CaseMode::Snake,
        CaseMode::Kebab,
    ];

    fn label(self) -> &'static str {
        match self {
            CaseMode::Keep => "Keep as is",
            CaseMode::Lower => "lower case",
            CaseMode::Upper => "UPPER CASE",
            CaseMode::Title => "Title Case",
            CaseMode::Snake => "snake_case",
            CaseMode::Kebab => "kebab-case",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum NumberPos {
    #[default]
    Before,
    After,
}

impl NumberPos {
    fn label(self) -> &'static str {
        match self {
            NumberPos::Before => "Before the name",
            NumberPos::After => "After the name",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Unchanged,
    Ready,
    Collision,
    Invalid,
    Error,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Unchanged => "Unchanged",
            Status::Ready => "Ready",
            Status::Collision => "Collision",
            Status::Invalid => "Invalid",
            Status::Error => "Error",
        }
    }
}

// ----------------------------------------------------------------- rules

#[derive(Clone, PartialEq, Default)]
struct Rules {
    find: String,
    replace: String,
    use_regex: bool,
    case_sensitive: bool,
    prefix: String,
    suffix: String,
    case_mode: CaseMode,
    numbering: bool,
    num_start: u32,
    num_step: u32,
    num_pad: usize,
    num_pos: NumberPos,
    template: String,
}

impl Rules {
    fn defaults() -> Self {
        Self { num_start: 1, num_step: 1, num_pad: 2, case_sensitive: true, ..Self::default() }
    }
}

fn split_words(s: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in s.chars() {
        if c.is_alphanumeric() {
            let upper = c.is_uppercase();
            if upper && prev_lower && !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            current.push(c);
            prev_lower = !upper;
        } else {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = false;
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn to_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if c.is_alphanumeric() {
            if start {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
            start = false;
        } else {
            out.push(c);
            start = true;
        }
    }
    out
}

fn apply_case(s: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Keep => s.to_string(),
        CaseMode::Lower => s.to_lowercase(),
        CaseMode::Upper => s.to_uppercase(),
        CaseMode::Title => to_title(s),
        CaseMode::Snake => split_words(s)
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("_"),
        CaseMode::Kebab => split_words(s)
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("-"),
    }
}

fn replace_insensitive(hay: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return hay.to_string();
    }
    let hay_chars: Vec<char> = hay.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    let mut out = String::with_capacity(hay.len());
    let mut i = 0usize;
    while i < hay_chars.len() {
        let mut matched = false;
        if i + needle_chars.len() <= hay_chars.len() {
            matched = hay_chars[i..i + needle_chars.len()]
                .iter()
                .zip(needle_chars.iter())
                .all(|(a, b)| a.eq_ignore_ascii_case(b));
        }
        if matched {
            out.push_str(with);
            i += needle_chars.len();
        } else {
            out.push(hay_chars[i]);
            i += 1;
        }
    }
    out
}

fn format_date(time: Option<SystemTime>) -> String {
    let secs = match time {
        Some(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        },
        None => match SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(_) => 0,
        },
    };
    match chrono::Local.timestamp_opt(secs, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d").to_string(),
        None => "0000-00-00".to_string(),
    }
}

fn random_token(len: usize) -> String {
    use rand::distributions::Alphanumeric;
    use rand::Rng;
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(len)
        .map(char::from)
        .collect()
}

fn split_name(name: &str) -> (String, String) {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_string())
        .unwrap_or_default();
    (stem, ext)
}

fn validate_name(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("The new name would be empty".to_string());
    }
    if name == "." || name == ".." {
        return Some("A file cannot be named . or ..".to_string());
    }
    const INVALID: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    if let Some(c) = name.chars().find(|c| INVALID.contains(c) || c.is_control()) {
        return Some(format!("The character '{c}' is not allowed in a file name"));
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Some("A file name cannot end with a space or a dot".to_string());
    }
    if name.len() > 255 {
        return Some("The name is longer than 255 bytes".to_string());
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        return Some("This is a reserved Windows device name".to_string());
    }
    None
}

/// Builds the new file name for one entry.
fn build_name(
    orig: &str,
    rules: &Rules,
    index: usize,
    parent: &str,
    modified: Option<SystemTime>,
    regex: Option<&Regex>,
) -> Result<String, String> {
    let (stem, ext) = split_name(orig);
    let mut name = stem.clone();

    if !rules.find.is_empty() {
        if rules.use_regex {
            let re = regex.ok_or_else(|| "The regular expression is not valid".to_string())?;
            name = re.replace_all(&name, rules.replace.as_str()).to_string();
        } else if rules.case_sensitive {
            name = name.replace(&rules.find, &rules.replace);
        } else {
            name = replace_insensitive(&name, &rules.find, &rules.replace);
        }
    }

    name = format!("{}{}{}", rules.prefix, name, rules.suffix);
    name = apply_case(&name, rules.case_mode);

    let number = rules
        .num_start
        .saturating_add((index as u32).saturating_mul(rules.num_step.max(1)));
    let padded = format!("{:0width$}", number, width = rules.num_pad.min(12));

    if rules.numbering {
        name = match rules.num_pos {
            NumberPos::Before => format!("{padded}{name}"),
            NumberPos::After => format!("{name}{padded}"),
        };
    }

    if !rules.template.trim().is_empty() {
        let template_has_ext = rules.template.contains("{ext}");
        let mut out = rules.template.clone();
        out = out.replace("{name}", &name);
        out = out.replace("{ext}", &ext);
        out = out.replace("{n}", &padded);
        out = out.replace("{date}", &format_date(modified));
        out = out.replace("{parent}", parent);
        out = out.replace("{rand}", &random_token(6));
        if !template_has_ext && !ext.is_empty() {
            out = format!("{out}.{ext}");
        }
        name = out;
    }

    if name.is_empty() {
        return Err("The rules produce an empty name".to_string());
    }
    Ok(name)
}

// ------------------------------------------------------------------ state

struct Entry {
    path: PathBuf,
    dir: PathBuf,
    orig: String,
    new: String,
    status: Status,
    note: Option<String>,
    modified: Option<SystemTime>,
}

struct LoadedFile {
    path: PathBuf,
    modified: Option<SystemTime>,
}

enum Msg {
    Applied { renamed: usize, errors: Vec<String>, undo: Vec<(PathBuf, PathBuf)> },
    Undone { restored: usize, errors: Vec<String> },
    Failed(String),
}

#[derive(Default)]
struct UndoBatch {
    pairs: Vec<(PathBuf, PathBuf)>,
    label: String,
}

pub struct BatchRename {
    folder: Option<PathBuf>,
    recursive: bool,
    files: Vec<Entry>,
    rules: Rules,
    regex_error: Option<String>,
    dirty: bool,
    load_job: Job<Vec<LoadedFile>>,
    running: bool,
    channel: Option<Channel<Msg>>,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    undo: Vec<UndoBatch>,
    summary: Option<String>,
    confirm_open: bool,
}

impl Default for BatchRename {
    fn default() -> Self {
        Self {
            folder: None,
            recursive: false,
            files: Vec::new(),
            rules: Rules::defaults(),
            regex_error: None,
            dirty: false,
            load_job: Job::default(),
            running: false,
            channel: None,
            cancel: Arc::new(AtomicBool::new(false)),
            done: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            undo: Vec::new(),
            summary: None,
            confirm_open: false,
        }
    }
}

// ------------------------------------------------------------- file system

fn collect_files(root: &Path, recursive: bool) -> Vec<LoadedFile> {
    let mut out: Vec<LoadedFile> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else { continue };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                if recursive {
                    stack.push(path);
                }
            } else if file_type.is_file() {
                let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
                out.push(LoadedFile { path, modified });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Renames every pair in two phases (source to temporary, temporary to
/// target) so that files swapping names cannot overwrite each other.
fn rename_batch(
    pairs: &[(PathBuf, PathBuf)],
    cancel: &AtomicBool,
    done: &AtomicU64,
) -> Result<(), String> {
    let pid = std::process::id();
    let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(pairs.len());
    for (i, (from, to)) in pairs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            // roll back what has been staged so far
            for (tmp, _, original) in staged.iter().rev() {
                let _ = std::fs::rename(tmp, original);
            }
            return Err("Cancelled".to_string());
        }
        let name = format!(".tooljar-rename-{pid}-{i}.tmp");
        let tmp = from.with_file_name(name);
        std::fs::rename(from, &tmp)
            .map_err(|e| format!("{}: {e}", util::file_name(from)))?;
        staged.push((tmp, to.clone(), from.clone()));
        done.fetch_add(1, Ordering::Relaxed);
    }
    let mut finished = 0usize;
    for (tmp, to, original) in staged.iter() {
        if let Err(e) = std::fs::rename(tmp, to) {
            // undo the finished renames, then restore the staged files
            for (done_tmp, done_to, _) in staged.iter().take(finished) {
                let _ = std::fs::rename(done_to, done_tmp);
            }
            for (staged_tmp, _, staged_original) in staged.iter() {
                let _ = std::fs::rename(staged_tmp, staged_original);
            }
            return Err(format!("{}: {e}", util::file_name(to)));
        }
        finished += 1;
        done.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

// --------------------------------------------------------------- tool impl

impl BatchRename {
    fn load_folder(&mut self, egui: &egui::Context) {
        let Some(folder) = self.folder.clone() else { return };
        let recursive = self.recursive;
        self.load_job = Job::spawn(egui, move || collect_files(&folder, recursive));
    }

    fn recompute(&mut self) {
        let regex = if self.rules.use_regex && !self.rules.find.is_empty() {
            match Regex::new(&self.rules.find) {
                Ok(re) => {
                    self.regex_error = None;
                    Some(re)
                }
                Err(e) => {
                    self.regex_error = Some(e.to_string());
                    None
                }
            }
        } else {
            self.regex_error = None;
            None
        };

        let originals: HashSet<String> = self
            .files
            .iter()
            .map(|e| normalize_key(&e.path))
            .collect();

        for index in 0..self.files.len() {
            let entry = &self.files[index];
            let parent = entry
                .dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            let modified = entry.modified;
            let built = build_name(&entry.orig, &self.rules, index, &parent, modified, regex.as_ref());
            let (new, status, note) = match built {
                Ok(name) => {
                    if name == entry.orig {
                        (name, Status::Unchanged, None)
                    } else if let Some(reason) = validate_name(&name) {
                        (name, Status::Invalid, Some(reason))
                    } else {
                        (name, Status::Ready, None)
                    }
                }
                Err(e) => (entry.orig.clone(), Status::Error, Some(e)),
            };
            let entry = &mut self.files[index];
            entry.new = new;
            entry.status = status;
            entry.note = note;
        }

        // Collisions inside the batch.
        let mut seen: HashMap<(String, String), usize> = HashMap::new();
        for entry in self.files.iter() {
            if entry.status == Status::Error || entry.status == Status::Invalid {
                continue;
            }
            let key = (
                normalize_key(&entry.dir),
                entry.new.to_lowercase(),
            );
            *seen.entry(key).or_insert(0) += 1;
        }
        let mut disk: Vec<(String, String)> = Vec::new();
        for entry in self.files.iter() {
            if entry.status != Status::Ready {
                continue;
            }
            let target = entry.dir.join(&entry.new);
            if target.exists() && !originals.contains(&normalize_key(&target)) {
                disk.push((normalize_key(&entry.dir), entry.new.to_lowercase()));
            }
        }
        for entry in self.files.iter_mut() {
            if entry.status != Status::Ready && entry.status != Status::Unchanged {
                continue;
            }
            let key = (normalize_key(&entry.dir), entry.new.to_lowercase());
            if seen.get(&key).copied().unwrap_or(0) > 1 {
                entry.status = Status::Collision;
                entry.note = Some("Another file in this batch gets the same name".to_string());
            } else if disk.contains(&key) {
                entry.status = Status::Collision;
                entry.note = Some("A file with this name already exists in the folder".to_string());
            }
        }
        self.dirty = false;
    }

    fn counts(&self) -> (usize, usize, usize) {
        let mut ready = 0;
        let mut unchanged = 0;
        let mut problems = 0;
        for entry in self.files.iter() {
            match entry.status {
                Status::Ready => ready += 1,
                Status::Unchanged => unchanged += 1,
                _ => problems += 1,
            }
        }
        (ready, unchanged, problems)
    }

    fn start_apply(&mut self, egui: &egui::Context) {
        let pairs: Vec<(PathBuf, PathBuf)> = self
            .files
            .iter()
            .filter(|e| e.status == Status::Ready)
            .map(|e| (e.path.clone(), e.dir.join(&e.new)))
            .collect();
        if pairs.is_empty() {
            return;
        }
        self.spawn_rename(pairs, true, egui);
    }

    fn start_undo(&mut self, egui: &egui::Context) {
        let Some(batch) = self.undo.pop() else { return };
        let pairs: Vec<(PathBuf, PathBuf)> = batch
            .pairs
            .iter()
            .map(|(new_path, old_path)| (new_path.clone(), old_path.clone()))
            .collect();
        self.spawn_rename(pairs, false, egui);
    }

    fn spawn_rename(&mut self, pairs: Vec<(PathBuf, PathBuf)>, forward: bool, egui: &egui::Context) {
        let (tx, channel) = Channel::new();
        self.channel = Some(channel);
        self.running = true;
        self.summary = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.done = Arc::new(AtomicU64::new(0));
        self.total = Arc::new(AtomicU64::new((pairs.len() * 2) as u64));
        let cancel = self.cancel.clone();
        let done = self.done.clone();
        let ctx = egui.clone();
        std::thread::spawn(move || {
            let result = rename_batch(&pairs, &cancel, &done);
            let msg = match result {
                Ok(()) => {
                    if forward {
                        Msg::Applied { renamed: pairs.len(), errors: Vec::new(), undo: pairs }
                    } else {
                        Msg::Undone { restored: pairs.len(), errors: Vec::new() }
                    }
                }
                Err(e) => {
                    if e == "Cancelled" {
                        Msg::Failed("The rename was cancelled, every file kept its name".to_string())
                    } else {
                        Msg::Failed(format!("Rename failed, nothing was changed: {e}"))
                    }
                }
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &mut ToolCtx) {
        let msgs: Vec<Msg> = self.channel.as_mut().map(|c| c.drain()).unwrap_or_default();
        let finished = self.channel.as_ref().map(|c| c.is_finished()).unwrap_or(false);
        let mut reload = false;
        for msg in msgs {
            match msg {
                Msg::Applied { renamed, undo, .. } => {
                    self.undo.push(UndoBatch {
                        pairs: undo,
                        label: format!("{renamed} file(s) renamed"),
                    });
                    self.summary = Some(format!("{renamed} file(s) renamed. Undo is available."));
                    ctx.toasts.success(format!("{renamed} file(s) renamed"));
                    reload = true;
                }
                Msg::Undone { restored, .. } => {
                    self.summary = Some(format!("{restored} file(s) restored to their previous name."));
                    ctx.toasts.success(format!("{restored} file(s) restored"));
                    reload = true;
                }
                Msg::Failed(err) => {
                    self.summary = Some(err.clone());
                    ctx.toasts.error(err);
                    reload = true;
                }
            }
        }
        if finished {
            self.channel = None;
            self.running = false;
            if reload {
                self.load_folder(ctx.egui);
            }
        }
    }

    fn rules_ui(&mut self, ui: &mut Ui) {
        let p = palette();
        let before = self.rules.clone();

        ui::card(ui, |ui| {
            ui::card_title(ui, "Rename rules");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Find").font(theme::font(12.0, "medium")).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.rules.find).desired_width(180.0));
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("Replace with").font(theme::font(12.0, "medium")).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.rules.replace).desired_width(180.0));
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.rules.use_regex, "Regular expression");
                ui.checkbox(&mut self.rules.case_sensitive, "Case sensitive");
            });
            if let Some(err) = self.regex_error.clone() {
                ui.label(RichText::new(format!("Invalid expression: {err}")).color(p.danger));
            }
            ui.add_space(6.0);
            ui::soft_separator(ui);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Prefix").font(theme::font(12.0, "medium")).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.rules.prefix).desired_width(180.0));
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("Suffix").font(theme::font(12.0, "medium")).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.rules.suffix).desired_width(180.0));
                });
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Case").color(p.muted));
                let mut mode = self.rules.case_mode;
                egui::ComboBox::from_id_salt("br_case")
                    .selected_text(mode.label())
                    .width(170.0)
                    .show_ui(ui, |ui| {
                        for candidate in CaseMode::ALL {
                            ui.selectable_value(&mut mode, candidate, candidate.label());
                        }
                    });
                self.rules.case_mode = mode;
            });
            ui.add_space(6.0);
            ui::switch_row(ui, "Numbering", "Insert a counter into the name", &mut self.rules.numbering);
            if self.rules.numbering {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Start").color(p.muted));
                    ui.add(egui::DragValue::new(&mut self.rules.num_start).range(0..=999_999));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Step").color(p.muted));
                    ui.add(egui::DragValue::new(&mut self.rules.num_step).range(1..=1000));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Padding").color(p.muted));
                    ui.add(egui::DragValue::new(&mut self.rules.num_pad).range(0..=12));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Position").color(p.muted));
                    let mut pos = self.rules.num_pos;
                    egui::ComboBox::from_id_salt("br_num_pos")
                        .selected_text(pos.label())
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut pos, NumberPos::Before, NumberPos::Before.label());
                            ui.selectable_value(&mut pos, NumberPos::After, NumberPos::After.label());
                        });
                    self.rules.num_pos = pos;
                });
            }
            ui.add_space(6.0);
            ui::soft_separator(ui);
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Template").font(theme::font(12.0, "medium")).color(p.muted));
                ui.add(
                    egui::TextEdit::singleline(&mut self.rules.template)
                        .hint_text("{name}-{n}")
                        .desired_width(ui.available_width()),
                );
            });
            ui.label(
                RichText::new("Tokens: {name} {ext} {n} {date} {parent} {rand}. The template replaces the name built by the rules above.")
                    .font(theme::font(12.0, "medium"))
                    .color(p.faint),
            );
        });

        if self.rules != before {
            self.dirty = true;
        }
    }

    fn table_ui(&self, ui: &mut Ui) {
        let p = palette();
        let show_dir = self.recursive;
        let columns = if show_dir { 4 } else { 3 };
        egui::Grid::new("br_table")
            .num_columns(columns)
            .striped(true)
            .min_col_width(90.0)
            .show(ui, |ui| {
                if show_dir {
                    ui.label(RichText::new("Folder").font(theme::font(11.0, "semibold")).color(p.faint));
                }
                for title in ["Original name", "New name", "Status"] {
                    ui.label(RichText::new(title).font(theme::font(11.0, "semibold")).color(p.faint));
                }
                ui.end_row();
                for entry in self.files.iter().take(MAX_ROWS) {
                    if show_dir {
                        ui.label(
                            RichText::new(util::truncate_middle(&entry.dir.to_string_lossy(), 30))
                                .font(theme::font(11.0, "medium"))
                                .color(p.faint),
                        );
                    }
                    ui.label(
                        RichText::new(util::truncate_middle(&entry.orig, 38))
                            .font(theme::font(12.0, "medium"))
                            .color(p.text),
                    );
                    let new_color = match entry.status {
                        Status::Ready => p.success,
                        Status::Unchanged => p.muted,
                        _ => p.danger,
                    };
                    let response = ui.label(
                        RichText::new(util::truncate_middle(&entry.new, 38))
                            .font(theme::font(12.0, "medium"))
                            .color(new_color),
                    );
                    if let Some(note) = &entry.note {
                        response.on_hover_text(note);
                    }
                    let color = match entry.status {
                        Status::Ready => p.success,
                        Status::Unchanged => p.faint,
                        Status::Collision => p.warning,
                        Status::Invalid | Status::Error => p.danger,
                    };
                    ui::badge(ui, entry.status.label(), color);
                    ui.end_row();
                }
            });
        if self.files.len() > MAX_ROWS {
            ui.label(
                RichText::new(format!("Showing the first {MAX_ROWS} of {} files", self.files.len()))
                    .font(theme::font(12.0, "medium"))
                    .color(p.faint),
            );
        }
    }
}

fn normalize_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

impl Tool for BatchRename {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "batch-rename",
            "Batch Rename",
            "Rename many files with patterns and rules",
            "pencil",
            Tab::Files,
        )
        .with_keywords(&["rename", "bulk", "pattern", "files"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        self.poll(ctx);

        if let Some(loaded) = self.load_job.poll() {
            self.files = loaded
                .into_iter()
                .map(|f| {
                    let dir = f.path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                    let orig = util::file_name(&f.path);
                    Entry {
                        path: f.path,
                        dir,
                        orig,
                        new: String::new(),
                        status: Status::Unchanged,
                        note: None,
                        modified: f.modified,
                    }
                })
                .collect();
            self.dirty = true;
        }

        ui::scroll_area(ui, "batch_rename", |ui| {
            // --- folder ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Folder");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let text = self
                        .folder
                        .as_ref()
                        .map(|d| d.to_string_lossy().to_string())
                        .unwrap_or_else(|| "No folder selected".to_string());
                    ui.label(RichText::new(util::truncate_middle(&text, 70)).color(p.text));
                    if ui::primary_button(ui, "Browse").clicked() {
                        let dialog = rfd::FileDialog::new().set_title("Select a folder");
                        let picked = match self.folder.as_ref() {
                            Some(dir) => dialog.set_directory(dir).pick_folder(),
                            None => dialog.pick_folder(),
                        };
                        if let Some(dir) = picked {
                            self.folder = Some(dir);
                            self.load_folder(ctx.egui);
                        }
                    }
                    if self.folder.is_some() && ui::secondary_button(ui, "Rescan").clicked() {
                        self.load_folder(ctx.egui);
                    }
                });
                let mut recursive = self.recursive;
                ui::switch_row(ui, "Include subfolders", "Rename files in every subfolder as well", &mut recursive);
                if recursive != self.recursive {
                    self.recursive = recursive;
                    if self.folder.is_some() {
                        self.load_folder(ctx.egui);
                    }
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{} file(s) loaded", self.files.len()))
                        .font(theme::font(12.0, "medium"))
                        .color(p.muted),
                );
            });
            ui.add_space(10.0);

            self.rules_ui(ui);
            ui.add_space(10.0);

            if self.dirty {
                self.recompute();
            }

            // --- preview ---
            ui::card(ui, |ui| {
                ui::card_title(ui, "Preview");
                ui.add_space(6.0);
                if self.files.is_empty() {
                    ui::empty_state(ui, "folder-open", "No files", "Pick a folder to load its files");
                } else {
                    let (ready, unchanged, problems) = self.counts();
                    ui.horizontal_wrapped(|ui| {
                        ui::badge(ui, &format!("{ready} will be renamed"), p.success);
                        ui::badge(ui, &format!("{unchanged} unchanged"), p.faint);
                        if problems > 0 {
                            ui::badge(ui, &format!("{problems} problem(s)"), p.danger);
                        }
                    });
                    ui.add_space(6.0);
                    if problems > 0 {
                        ui.label(
                            RichText::new("Fix the collisions and invalid names before applying.")
                                .font(theme::font(12.0, "medium"))
                                .color(p.danger),
                        );
                        ui.add_space(4.0);
                    }
                    self.table_ui(ui);
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let can_apply = !self.running && !self.files.is_empty() && self.counts().2 == 0 && self.counts().0 > 0;
                    if apply_button(ui, can_apply, "Apply rename").clicked() {
                        if ctx.config.confirm_destructive {
                            self.confirm_open = true;
                        } else {
                            self.start_apply(ctx.egui);
                        }
                    }
                    if self.running && ui::secondary_button(ui, "Cancel").clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                    if !self.undo.is_empty() && !self.running && ui::secondary_button(ui, "Undo last rename").clicked() {
                        self.start_undo(ctx.egui);
                    }
                });
                if self.running {
                    let done = self.done.load(Ordering::Relaxed);
                    let total = self.total.load(Ordering::Relaxed).max(1);
                    ui.add_space(6.0);
                    ui::progress_bar(ui, util::percent(done as f64, total as f64) / 100.0, p.accent);
                }
                if let Some(summary) = self.summary.clone() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(summary).color(p.text));
                }
            });

            // --- undo log ---
            if !self.undo.is_empty() {
                ui.add_space(10.0);
                ui::card(ui, |ui| {
                    ui::card_title(ui, "Undo log");
                    ui.add_space(6.0);
                    for (i, batch) in self.undo.iter().rev().enumerate() {
                        ui.horizontal(|ui| {
                            crate::icons::show(ui, "rotate-ccw", 14.0, p.muted);
                            ui.label(
                                RichText::new(format!("{} - {}", i + 1, batch.label))
                                    .font(theme::font(12.0, "medium"))
                                    .color(p.text),
                            );
                        });
                    }
                    ui.label(
                        RichText::new("Undo is only available in this session.")
                            .font(theme::font(12.0, "medium"))
                            .color(p.faint),
                    );
                });
            }
        });

        if self.confirm_open {
            let (ready, _, _) = self.counts();
            let mut confirm = ui::Confirm::new(
                "Rename files",
                &format!("{ready} file(s) will be renamed on disk. You can undo this while ToolJar stays open."),
            )
            .with_yes("Rename");
            confirm.open = true;
            confirm.show(ctx.egui, || {
                self.start_apply(ctx.egui);
            });
            self.confirm_open = confirm.open;
        }
    }
}

/// Accent button that can be disabled.
fn apply_button(ui: &mut Ui, enabled: bool, label: &str) -> egui::Response {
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
    registry.register(Box::new(BatchRename::default()));
}
