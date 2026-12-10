//! Startup Manager tool.
//!
//! Lists everything that starts with Windows: the `Run` and `RunOnce` registry
//! values of the current user and of the machine (including the 32 bit view)
//! plus both Startup folders. Entries can be disabled (moved to a
//! `ToolJarDisabled` subkey or renamed with a `.disabled` suffix), restored,
//! deleted and new ones can be added.

use egui::{Color32, Layout, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::path::{Path, PathBuf};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{file_name, format_bytes, truncate_middle};

const DISABLED_SUBKEY: &str = "ToolJarDisabled";
const DISABLED_SUFFIX: &str = ".disabled";
const RUN_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_ONCE_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\RunOnce";
const RUN_WOW_KEY: &str = "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
const SWITCH_COLUMN: f32 = 48.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hive {
    CurrentUser,
    LocalMachine,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    HkcuRun,
    HklmRun,
    HklmWowRun,
    HkcuRunOnce,
    HklmRunOnce,
    UserFolder,
    CommonFolder,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::HkcuRun => "HKCU Run",
            Source::HklmRun => "HKLM Run",
            Source::HklmWowRun => "HKLM Run (32 bit)",
            Source::HkcuRunOnce => "HKCU RunOnce",
            Source::HklmRunOnce => "HKLM RunOnce",
            Source::UserFolder => "User Startup folder",
            Source::CommonFolder => "All users Startup folder",
        }
    }
}

#[derive(Clone, Debug)]
enum Target {
    Registry { hive: Hive, subkey: String },
    File { path: PathBuf },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Impact {
    Low,
    Medium,
    High,
    Unknown,
}

impl Impact {
    fn label(self) -> &'static str {
        match self {
            Impact::Low => "Low",
            Impact::Medium => "Medium",
            Impact::High => "High",
            Impact::Unknown => "Unknown",
        }
    }
}

#[derive(Clone)]
struct Entry {
    name: String,
    command: String,
    source: Source,
    enabled: bool,
    target: Target,
    impact: Impact,
    size: Option<u64>,
}

#[derive(Clone, Copy)]
enum RowAction {
    Toggle(usize, bool),
    Delete(usize),
}

/// Column widths shared by the header and the rows.
struct Columns {
    name: f32,
    command: f32,
    location: Option<f32>,
    impact: f32,
    actions: f32,
}

impl Columns {
    fn new(width: f32, compact: bool) -> Self {
        let location = if compact { None } else { Some(180.0) };
        let fixed = SWITCH_COLUMN + 70.0 + 44.0 + location.unwrap_or(0.0);
        let flexible = (width - fixed - 16.0).max(200.0);
        Self {
            name: (flexible * 0.36).clamp(110.0, 280.0),
            command: flexible * 0.64,
            location,
            impact: 70.0,
            actions: 44.0,
        }
    }
}

pub struct StartupManager {
    job: Job<Vec<Entry>>,
    entries: Vec<Entry>,
    loaded: bool,
    search: String,
    error: Option<String>,
    confirm: ui::Confirm,
    delete_index: Option<usize>,
    add_open: bool,
    add_name: String,
    add_command: String,
}

impl Default for StartupManager {
    fn default() -> Self {
        Self {
            job: Job::default(),
            entries: Vec::new(),
            loaded: false,
            search: String::new(),
            error: None,
            confirm: ui::Confirm::new("Delete startup entry", "Are you sure?"),
            delete_index: None,
            add_open: false,
            add_name: String::new(),
            add_command: String::new(),
        }
    }
}

impl StartupManager {
    fn refresh(&mut self, ctx: &ToolCtx) {
        if !self.job.is_running() {
            self.job = Job::spawn(ctx.egui, scan);
        }
    }

    fn apply(&mut self, action: RowAction, ctx: &mut ToolCtx) {
        match action {
            RowAction::Toggle(index, enable) => {
                let Some(entry) = self.entries.get(index).cloned() else {
                    return;
                };
                match set_enabled(&entry, enable) {
                    Ok(()) => {
                        self.error = None;
                        ctx.toasts.success(if enable {
                            format!("{} will start with Windows again", entry.name)
                        } else {
                            format!("{} is disabled", entry.name)
                        });
                    }
                    Err(e) => {
                        self.error = Some(e.clone());
                        ctx.toasts.error(e);
                    }
                }
                self.refresh(ctx);
            }
            RowAction::Delete(index) => {
                let Some(entry) = self.entries.get(index).cloned() else {
                    return;
                };
                match delete_entry(&entry) {
                    Ok(()) => {
                        self.error = None;
                        ctx.toasts.success(format!("Removed {}", entry.name));
                    }
                    Err(e) => {
                        self.error = Some(e.clone());
                        ctx.toasts.error(e);
                    }
                }
                self.refresh(ctx);
            }
        }
    }

    fn visible(&self) -> Vec<usize> {
        let query = self.search.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                query.is_empty()
                    || entry.name.to_lowercase().contains(&query)
                    || entry.command.to_lowercase().contains(&query)
                    || entry.source.label().to_lowercase().contains(&query)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn add_dialog(&mut self, ui: &Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let mut open = self.add_open;
        egui::Window::new("Add startup entry")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.set_max_width(420.0);
                ui.label(
                    RichText::new("The entry is created in HKCU Run, so it only affects your account.")
                        .color(p.muted),
                );
                ui.add_space(8.0);
                ui::labeled_input(ui, "Name", &mut self.add_name, "My application");
                ui.add_space(6.0);
                ui::labeled_input(ui, "Command", &mut self.add_command, "\"C:\\Program Files\\App\\app.exe\"");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui::secondary_button(ui, "Browse...").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Programs", &["exe", "bat", "cmd", "lnk"])
                            .pick_file()
                        {
                            self.add_command = format!("\"{}\"", path.to_string_lossy());
                            if self.add_name.trim().is_empty() {
                                self.add_name = file_name(&path);
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::primary_button(ui, "Add").clicked() {
                            match add_entry(&self.add_name, &self.add_command) {
                                Ok(()) => {
                                    ctx.toasts.success("Startup entry created");
                                    self.add_name.clear();
                                    self.add_command.clear();
                                    self.add_open = false;
                                    self.refresh(ctx);
                                }
                                Err(e) => {
                                    self.error = Some(e.clone());
                                    ctx.toasts.error(e);
                                }
                            }
                        }
                        if ui::secondary_button(ui, "Cancel").clicked() {
                            self.add_open = false;
                        }
                    });
                });
            });
        self.add_open = open && self.add_open;
    }
}

impl Tool for StartupManager {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "startup-manager",
            "Startup Manager",
            "Control which programs start with Windows",
            "rocket",
            Tab::System,
        )
        .with_keywords(&["boot", "autorun", "startup", "registry"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if !self.loaded {
            self.loaded = true;
            self.refresh(ctx);
        }
        if let Some(entries) = self.job.poll() {
            self.entries = entries;
        }

        let p = palette();
        let width = ui.available_width();
        let compact = width < 780.0;
        let columns = Columns::new(width, compact);

        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui::search_field(ui, &mut self.search, "Search startup entries", 220.0);
                if ui::secondary_button(ui, "Refresh").clicked() {
                    self.refresh(ctx);
                }
                if ui::primary_button(ui, "Add entry").clicked() {
                    self.add_open = true;
                }
                if self.job.is_running() {
                    ui.label(RichText::new("Scanning...").color(p.muted));
                }
            });
            let enabled = self.entries.iter().filter(|e| e.enabled).count();
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{} entries, {} enabled, {} disabled",
                    self.entries.len(),
                    enabled,
                    self.entries.len() - enabled
                ))
                .font(theme::font(12.0, "medium"))
                .color(p.muted),
            );
            if let Some(error) = &self.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(p.danger));
            }
        });
        ui.add_space(8.0);

        let visible = self.visible();
        let mut action: Option<RowAction> = None;

        ui::card_flush(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                header_cell(ui, "", SWITCH_COLUMN);
                header_cell(ui, "Name", columns.name);
                header_cell(ui, "Command", columns.command);
                if let Some(location) = columns.location {
                    header_cell(ui, "Location", location);
                }
                header_cell(ui, "Impact", columns.impact);
                header_cell(ui, "", columns.actions);
            });
            ui.add_space(4.0);
            ui::soft_separator(ui);

            if visible.is_empty() {
                ui::empty_state(
                    ui,
                    "rocket",
                    "No startup entries",
                    "Nothing matches the search, or this platform has no startup entries.",
                );
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("startup-rows")
                .max_height(ui.available_height().clamp(220.0, 620.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let row_width = ui.available_width();
                    for index in visible.iter().copied() {
                        let Some(entry) = self.entries.get(index) else {
                            continue;
                        };
                        let (rect, response) = ui.allocate_exact_size(Vec2::new(row_width, 26.0), Sense::hover());
                        if response.hovered() {
                            ui.painter().rect_filled(rect, theme::rounding(4), p.card_hover);
                        }
                        let y = rect.center().y;

                        let switch_rect =
                            Rect::from_min_size(egui::pos2(rect.left() + 6.0, y - 10.0), Vec2::new(36.0, 20.0));
                        let switch_response =
                            ui.interact(switch_rect, egui::Id::new(("startup-switch", index)), Sense::click());
                        if switch_response.clicked() {
                            action = Some(RowAction::Toggle(index, !entry.enabled));
                        }
                        draw_switch(ui, switch_rect, entry.enabled, switch_response.id);

                        let mut x = rect.left() + SWITCH_COLUMN;
                        let name_color = if entry.enabled { p.text } else { p.muted };
                        cell_text(ui, x, y, columns.name, &entry.name, name_color, true);
                        x += columns.name;
                        cell_text(ui, x, y, columns.command, &entry.command, p.muted, false);
                        x += columns.command;
                        if let Some(location) = columns.location {
                            cell_text(ui, x, y, location, entry.source.label(), p.muted, false);
                            x += location;
                        }
                        let impact_color = match entry.impact {
                            Impact::High => p.danger,
                            Impact::Medium => p.warning,
                            Impact::Low => p.success,
                            Impact::Unknown => p.faint,
                        };
                        cell_text(ui, x, y, columns.impact, entry.impact.label(), impact_color, false);
                        x += columns.impact;

                        let delete_rect = Rect::from_min_size(egui::pos2(x + 10.0, y - 10.0), Vec2::splat(20.0));
                        let delete_response =
                            ui.interact(delete_rect, egui::Id::new(("startup-delete", index)), Sense::click());
                        crate::icons::paint_at(
                            ui,
                            delete_rect.shrink(3.0),
                            "trash",
                            if delete_response.hovered() { p.danger } else { p.faint },
                        );
                        if delete_response.clicked() {
                            action = Some(RowAction::Delete(index));
                        }

                        let mut tip = format!("{}\n{}\n{}", entry.name, entry.command, entry.source.label());
                        if let Some(size) = entry.size {
                            tip.push_str(&format!("\nProgram size: {}", format_bytes(size)));
                        }
                        response.on_hover_text(tip);
                    }
                });
            ui.add_space(6.0);
        });

        if let Some(RowAction::Delete(index)) = action {
            if ctx.config.confirm_destructive {
                let name = self.entries.get(index).map(|e| e.name.clone()).unwrap_or_default();
                self.confirm = ui::Confirm::new(
                    "Delete startup entry",
                    &format!("Remove \"{name}\" from the startup entries? This cannot be undone."),
                )
                .with_yes("Delete");
                self.confirm.open = true;
                self.delete_index = Some(index);
            } else {
                self.apply(RowAction::Delete(index), ctx);
            }
        } else if let Some(action) = action {
            self.apply(action, ctx);
        }

        if let Some(index) = self.delete_index {
            let mut confirmed = false;
            self.confirm.show(ctx.egui, || confirmed = true);
            if confirmed {
                self.delete_index = None;
                self.apply(RowAction::Delete(index), ctx);
            } else if !self.confirm.open {
                self.delete_index = None;
            }
        }

        if self.add_open {
            self.add_dialog(ui, ctx);
        }
    }
}

fn header_cell(ui: &mut Ui, title: &str, width: f32) {
    let p = palette();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    if title.is_empty() {
        return;
    }
    let galley = ui
        .painter()
        .layout_no_wrap(title.to_uppercase(), theme::font(11.0, "semibold"), p.muted);
    ui.painter()
        .galley(egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0), galley, p.muted);
}

fn cell_text(ui: &Ui, x: f32, y: f32, width: f32, text: &str, color: Color32, strong: bool) {
    let font = if strong { theme::font(12.5, "semibold") } else { theme::font(12.0, "medium") };
    let max_chars = ((width - 12.0) / 6.4).max(6.0) as usize;
    let galley = ui.painter().layout_no_wrap(truncate_middle(text, max_chars), font, color);
    ui.painter().galley(egui::pos2(x + 6.0, y - galley.size().y / 2.0), galley, color);
}

fn draw_switch(ui: &Ui, rect: Rect, on: bool, id: egui::Id) {
    let p = palette();
    let t = ui.ctx().animate_bool(id, on);
    let bg = theme::mix(p.input, p.accent, t);
    ui.painter().rect_filled(rect, theme::rounding(10), bg);
    ui.painter().rect_stroke(rect, theme::rounding(10), Stroke::new(1.0_f32, p.border));
    let r = rect.height() / 2.0 - 3.0;
    let x = egui::lerp(rect.left() + r + 3.0..=rect.right() - r - 3.0, t);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), r, Color32::WHITE);
}

// --------------------------------------------------------------- scanning

fn scan() -> Vec<Entry> {
    let mut out = Vec::new();
    scan_registry(&mut out);
    scan_folders(&mut out);
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn make_entry(name: String, command: String, source: Source, enabled: bool, target: Target) -> Entry {
    let (impact, size) = estimate_impact(&command);
    Entry { name, command, source, enabled, target, impact, size }
}

fn scan_folders(out: &mut Vec<Entry>) {
    for (dir, source) in startup_folders() {
        let Ok(reader) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in reader.flatten() {
            let path = item.path();
            if !path.is_file() {
                continue;
            }
            let raw_name = file_name(&path);
            if raw_name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let disabled = raw_name.to_lowercase().ends_with(DISABLED_SUFFIX);
            let name = if disabled {
                raw_name[..raw_name.len() - DISABLED_SUFFIX.len()].to_string()
            } else {
                raw_name
            };
            out.push(make_entry(
                name,
                path.to_string_lossy().to_string(),
                source,
                !disabled,
                Target::File { path },
            ));
        }
    }
}

fn startup_folders() -> Vec<(PathBuf, Source)> {
    let mut out = Vec::new();
    if let Some(appdata) = dirs::data_dir() {
        out.push((
            appdata.join("Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
            Source::UserFolder,
        ));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        out.push((
            PathBuf::from(program_data).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup"),
            Source::CommonFolder,
        ));
    }
    out
}

/// Cheap impact estimate based on the size of the program that will start.
fn estimate_impact(command: &str) -> (Impact, Option<u64>) {
    let Some(path) = target_path(command) else {
        return (Impact::Unknown, None);
    };
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_file() => {
            let size = meta.len();
            let impact = if size > 60 * 1024 * 1024 {
                Impact::High
            } else if size > 12 * 1024 * 1024 {
                Impact::Medium
            } else {
                Impact::Low
            };
            (impact, Some(size))
        }
        _ => (Impact::Unknown, None),
    }
}

fn target_path(command: &str) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next()?.to_string()
    } else if Path::new(trimmed).exists() {
        trimmed.to_string()
    } else {
        trimmed.split_whitespace().next()?.to_string()
    };
    let expanded = expand_env(&raw);
    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        Some(path)
    } else {
        None
    }
}

fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                return out;
            }
        }
    }
    out.push_str(rest);
    out
}

fn set_enabled(entry: &Entry, enable: bool) -> Result<(), String> {
    match &entry.target {
        Target::File { path } => {
            let raw = path.to_string_lossy().to_string();
            let disabled = raw.to_lowercase().ends_with(DISABLED_SUFFIX);
            let new_path = if enable {
                if !disabled {
                    return Ok(());
                }
                PathBuf::from(&raw[..raw.len() - DISABLED_SUFFIX.len()])
            } else {
                if disabled {
                    return Ok(());
                }
                PathBuf::from(format!("{raw}{DISABLED_SUFFIX}"))
            };
            std::fs::rename(path, &new_path).map_err(|e| format!("Could not rename the file: {e}"))
        }
        Target::Registry { hive, subkey } => registry_set_enabled(*hive, subkey, &entry.name, enable),
    }
}

fn delete_entry(entry: &Entry) -> Result<(), String> {
    match &entry.target {
        Target::File { path } => {
            std::fs::remove_file(path).map_err(|e| format!("Could not delete the file: {e}"))
        }
        Target::Registry { hive, subkey } => registry_delete(*hive, subkey, &entry.name, entry.enabled),
    }
}

fn add_entry(name: &str, command: &str) -> Result<(), String> {
    let name = name.trim();
    let command = command.trim();
    if name.is_empty() {
        return Err("Enter a name for the entry".to_string());
    }
    if command.is_empty() {
        return Err("Enter a command for the entry".to_string());
    }
    registry_add(name, command)
}

// --------------------------------------------------------------- registry

#[cfg(windows)]
fn hive_key(hive: Hive) -> winreg::RegKey {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    match hive {
        Hive::CurrentUser => winreg::RegKey::predef(HKEY_CURRENT_USER),
        Hive::LocalMachine => winreg::RegKey::predef(HKEY_LOCAL_MACHINE),
    }
}

#[cfg(windows)]
fn scan_registry(out: &mut Vec<Entry>) {
    use winreg::enums::KEY_READ;

    let sources = [
        (Hive::CurrentUser, RUN_KEY, Source::HkcuRun),
        (Hive::LocalMachine, RUN_KEY, Source::HklmRun),
        (Hive::LocalMachine, RUN_WOW_KEY, Source::HklmWowRun),
        (Hive::CurrentUser, RUN_ONCE_KEY, Source::HkcuRunOnce),
        (Hive::LocalMachine, RUN_ONCE_KEY, Source::HklmRunOnce),
    ];

    for (hive, subkey, source) in sources {
        let root = hive_key(hive);
        let Ok(key) = root.open_subkey_with_flags(subkey, KEY_READ) else {
            continue;
        };
        for item in key.enum_values().flatten() {
            let (name, value) = item;
            if name.trim().is_empty() {
                continue;
            }
            out.push(make_entry(
                name,
                value.to_string(),
                source,
                true,
                Target::Registry { hive, subkey: subkey.to_string() },
            ));
        }
        let disabled_path = format!("{subkey}\\{DISABLED_SUBKEY}");
        if let Ok(disabled_key) = root.open_subkey_with_flags(&disabled_path, KEY_READ) {
            for item in disabled_key.enum_values().flatten() {
                let (name, value) = item;
                if name.trim().is_empty() {
                    continue;
                }
                out.push(make_entry(
                    name,
                    value.to_string(),
                    source,
                    false,
                    Target::Registry { hive, subkey: subkey.to_string() },
                ));
            }
        }
    }
}

#[cfg(not(windows))]
fn scan_registry(_out: &mut Vec<Entry>) {}

#[cfg(windows)]
fn registry_set_enabled(hive: Hive, subkey: &str, name: &str, enable: bool) -> Result<(), String> {
    use winreg::enums::{KEY_QUERY_VALUE, KEY_SET_VALUE};

    let root = hive_key(hive);
    let run_key = root
        .open_subkey_with_flags(subkey, KEY_QUERY_VALUE | KEY_SET_VALUE)
        .map_err(|e| format!("Could not open the key, administrator rights may be required: {e}"))?;
    let disabled_path = format!("{subkey}\\{DISABLED_SUBKEY}");

    if enable {
        let disabled_key = root
            .open_subkey_with_flags(&disabled_path, KEY_QUERY_VALUE | KEY_SET_VALUE)
            .map_err(|e| format!("Could not open the disabled entries: {e}"))?;
        let command: String = disabled_key
            .get_value(name)
            .map_err(|e| format!("Could not read the entry: {e}"))?;
        disabled_key
            .delete_value(name)
            .map_err(|e| format!("Could not move the entry: {e}"))?;
        run_key
            .set_value(name, &command)
            .map_err(|e| format!("Could not restore the entry: {e}"))?;
    } else {
        let command: String = run_key
            .get_value(name)
            .map_err(|e| format!("Could not read the entry: {e}"))?;
        run_key
            .delete_value(name)
            .map_err(|e| format!("Could not move the entry: {e}"))?;
        let (disabled_key, _) = root
            .create_subkey_with_flags(&disabled_path, KEY_QUERY_VALUE | KEY_SET_VALUE)
            .map_err(|e| format!("Could not create the disabled entries key: {e}"))?;
        disabled_key
            .set_value(name, &command)
            .map_err(|e| format!("Could not store the entry: {e}"))?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn registry_set_enabled(_hive: Hive, _subkey: &str, _name: &str, _enable: bool) -> Result<(), String> {
    Err("The startup registry is only available on Windows".to_string())
}

#[cfg(windows)]
fn registry_delete(hive: Hive, subkey: &str, name: &str, enabled: bool) -> Result<(), String> {
    use winreg::enums::{KEY_QUERY_VALUE, KEY_SET_VALUE};

    let root = hive_key(hive);
    let path = if enabled {
        subkey.to_string()
    } else {
        format!("{subkey}\\{DISABLED_SUBKEY}")
    };
    let key = root
        .open_subkey_with_flags(&path, KEY_QUERY_VALUE | KEY_SET_VALUE)
        .map_err(|e| format!("Could not open the key, administrator rights may be required: {e}"))?;
    key.delete_value(name)
        .map_err(|e| format!("Could not delete the entry: {e}"))
}

#[cfg(not(windows))]
fn registry_delete(_hive: Hive, _subkey: &str, _name: &str, _enabled: bool) -> Result<(), String> {
    Err("The startup registry is only available on Windows".to_string())
}

#[cfg(windows)]
fn registry_add(name: &str, command: &str) -> Result<(), String> {
    use winreg::enums::{KEY_QUERY_VALUE, KEY_SET_VALUE};

    let root = hive_key(Hive::CurrentUser);
    let key = root
        .open_subkey_with_flags(RUN_KEY, KEY_QUERY_VALUE | KEY_SET_VALUE)
        .map_err(|e| format!("Could not open HKCU Run: {e}"))?;
    key.set_value(name, &command)
        .map_err(|e| format!("Could not create the entry: {e}"))
}

#[cfg(not(windows))]
fn registry_add(_name: &str, _command: &str) -> Result<(), String> {
    Err("The startup registry is only available on Windows".to_string())
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(StartupManager::default()));
}
