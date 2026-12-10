//! Clipboard Manager tool.
//!
//! A background thread polls the system clipboard and every new text is added
//! to a searchable history. The history can be persisted next to the
//! application configuration file.

use egui::{Align, Layout, RichText, Sense, Ui};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::config::AppConfig;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Channel, Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

/// Hard limit on the number of stored entries.
const MAX_ENTRIES: usize = 200;
/// Longest text kept for one entry, longer clipboard payloads are cut.
const MAX_TEXT_CHARS: usize = 20_000;
const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Serialize, Deserialize)]
struct ClipEntry {
    id: u64,
    text: String,
    when: String,
    #[serde(default)]
    pinned: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct HistoryDoc {
    #[serde(default)]
    entries: Vec<ClipEntry>,
}

/// Message sent by the polling thread.
enum ClipEvent {
    Text(String),
    Unavailable,
}

enum Pending {
    ClearAll,
    Delete(u64),
}

pub struct ClipboardManager {
    entries: Vec<ClipEntry>,
    next_id: u64,
    query: String,
    channel: Channel<ClipEvent>,
    stop: Arc<AtomicBool>,
    /// The persisted history was requested at least once.
    load_started: bool,
    load_job: Job<Result<HistoryDoc, String>>,
    dirty: bool,
    save_job: Job<Result<(), String>>,
    pending: Option<Pending>,
    confirm: ui::Confirm,
    warning: Option<String>,
}

impl Default for ClipboardManager {
    fn default() -> Self {
        let (tx, channel) = Channel::new();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let _ = std::thread::Builder::new().name("tooljar-clipboard".to_string()).spawn(move || {
            let mut clipboard = match arboard::Clipboard::new() {
                Ok(clipboard) => clipboard,
                Err(_) => {
                    let _ = tx.send(ClipEvent::Unavailable);
                    return;
                }
            };
            let mut last = String::new();
            while !thread_stop.load(Ordering::Relaxed) {
                if let Ok(text) = clipboard.get_text() {
                    if text != last && !text.trim().is_empty() {
                        last = text.clone();
                        // Bound the size of a queued message, the entry is cut again on arrival.
                        let bounded: String = if text.chars().count() > MAX_TEXT_CHARS {
                            text.chars().take(MAX_TEXT_CHARS).collect()
                        } else {
                            text
                        };
                        if tx.send(ClipEvent::Text(bounded)).is_err() {
                            break;
                        }
                    }
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        });

        Self {
            entries: Vec::new(),
            next_id: 1,
            query: String::new(),
            channel,
            stop,
            load_started: false,
            load_job: Job::default(),
            dirty: false,
            save_job: Job::default(),
            pending: None,
            confirm: ui::Confirm::new("Clear clipboard history", "Remove every entry from the clipboard history?").with_yes("Clear"),
            warning: None,
        }
    }
}

impl Drop for ClipboardManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn history_path() -> PathBuf {
    AppConfig::path()
        .parent()
        .map(|dir| dir.join("clipboard_history.json"))
        .unwrap_or_else(|| PathBuf::from("clipboard_history.json"))
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

impl ClipboardManager {
    fn insert(&mut self, text: String) {
        let mut text = text;
        if text.chars().count() > MAX_TEXT_CHARS {
            text = text.chars().take(MAX_TEXT_CHARS).collect();
        }
        if let Some(index) = self.entries.iter().position(|entry| entry.text == text) {
            let mut entry = self.entries.remove(index);
            entry.when = now();
            entry.id = self.next_id;
            self.next_id += 1;
            self.entries.insert(0, entry);
        } else {
            let id = self.next_id;
            self.next_id += 1;
            self.entries.insert(0, ClipEntry { id, text, when: now(), pinned: false });
        }
        self.trim();
        self.dirty = true;
    }

    /// Drop the oldest entries until the hard limit is respected.
    fn trim(&mut self) {
        while self.entries.len() > MAX_ENTRIES {
            match self.entries.iter().rposition(|entry| !entry.pinned) {
                Some(index) => {
                    self.entries.remove(index);
                }
                None => {
                    self.entries.pop();
                }
            }
        }
    }

    fn merge_loaded(&mut self, doc: HistoryDoc) {
        for entry in doc.entries {
            if entry.text.is_empty() || self.entries.iter().any(|existing| existing.text == entry.text) {
                continue;
            }
            self.next_id = self.next_id.max(entry.id + 1);
            self.entries.push(entry);
        }
        self.trim();
    }

    /// Entries that match the search field, pinned ones first.
    fn visible(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let mut indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| query.is_empty() || entry.text.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect();
        indices.sort_by(|a, b| {
            let left = &self.entries[*a];
            let right = &self.entries[*b];
            right.pinned.cmp(&left.pinned).then_with(|| a.cmp(b))
        });
        indices
    }

    fn preview(text: &str) -> String {
        let first_line = text.lines().next().unwrap_or("");
        crate::util::truncate_middle(first_line, 90)
    }

    fn list_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            let indices = self.visible();
            if indices.is_empty() {
                ui.add_space(6.0);
                if self.entries.is_empty() {
                    ui::empty_state(ui, "clipboard", "Nothing copied yet", "Copy some text and it shows up here.");
                } else {
                    ui::empty_state(ui, "search", "No matches", "No entry contains the search text.");
                }
                return;
            }

            let mut copy: Option<String> = None;
            let mut toggle_pin: Option<u64> = None;
            let mut delete: Option<u64> = None;
            for (row, index) in indices.iter().enumerate() {
                let entry = &self.entries[*index];
                let id = entry.id;
                let pinned = entry.pinned;
                ui.horizontal(|ui| {
                    if ui::icon_button(ui, "pin", if pinned { "Unpin" } else { "Pin" }).clicked() {
                        toggle_pin = Some(id);
                    }
                    let label = ui.add(
                        egui::Label::new(RichText::new(Self::preview(&entry.text)).color(p.text))
                            .sense(Sense::click())
                            .truncate(),
                    );
                    if label.clicked() {
                        copy = Some(entry.text.clone());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui::icon_button(ui, "trash", "Delete").clicked() {
                            delete = Some(id);
                        }
                        if ui::copy_button(ui, &entry.text).clicked() {
                            copy = Some(entry.text.clone());
                        }
                        if pinned {
                            ui::badge(ui, "Pinned", p.accent);
                        }
                        ui.label(RichText::new(&entry.when).font(font(12.0, "medium")).color(p.faint));
                    });
                });
                if row + 1 < indices.len() {
                    ui::soft_separator(ui);
                }
            }

            if let Some(text) = copy {
                ui::copy_text(ui, text);
                ctx.toasts.success("Copied back to the clipboard");
            }
            if let Some(id) = toggle_pin {
                if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
                    entry.pinned = !entry.pinned;
                }
                self.dirty = true;
            }
            if let Some(id) = delete {
                if ctx.config.confirm_destructive {
                    self.pending = Some(Pending::Delete(id));
                    self.confirm.title = "Delete entry".to_string();
                    self.confirm.message = "Remove this entry from the clipboard history?".to_string();
                    self.confirm.yes_label = "Delete".to_string();
                    self.confirm.open = true;
                } else {
                    self.entries.retain(|entry| entry.id != id);
                    self.dirty = true;
                }
            }
        });
    }
}

impl Tool for ClipboardManager {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "clipboard-manager",
            "Clipboard Manager",
            "Browse and reuse your clipboard history",
            "clipboard",
            Tab::More,
        )
        .with_keywords(&["clipboard", "paste", "history", "copy"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        // New clipboard contents.
        for event in self.channel.drain() {
            match event {
                ClipEvent::Text(text) => self.insert(text),
                ClipEvent::Unavailable => {
                    self.warning = Some("The system clipboard is not available on this machine.".to_string());
                }
            }
        }

        // History file: load once, save when it changed.
        if !self.load_started {
            self.load_started = true;
            if ctx.config.clipboard_history {
                self.load_job = Job::spawn(ctx.egui, move || {
                    let path = history_path();
                    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                    serde_json::from_str::<HistoryDoc>(&text).map_err(|e| e.to_string())
                });
            }
        }
        if let Some(result) = self.load_job.poll() {
            match result {
                Ok(doc) => self.merge_loaded(doc),
                Err(_) => {
                    // A missing or broken file simply means an empty history.
                }
            }
        }
        if self.dirty && ctx.config.clipboard_history && !self.save_job.is_running() {
            self.dirty = false;
            let doc = HistoryDoc { entries: self.entries.clone() };
            self.save_job = Job::spawn(ctx.egui, move || {
                let path = history_path();
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
                std::fs::write(&path, text).map_err(|e| e.to_string())
            });
        }
        if let Some(result) = self.save_job.poll() {
            if let Err(error) = result {
                ctx.toasts.error(format!("Could not save the clipboard history: {error}"));
            }
        }

        let mut confirmed = false;
        self.confirm.show(ctx.egui, || confirmed = true);
        if confirmed {
            match self.pending.take() {
                Some(Pending::ClearAll) => {
                    self.entries.clear();
                    self.dirty = true;
                }
                Some(Pending::Delete(id)) => {
                    self.entries.retain(|entry| entry.id != id);
                    self.dirty = true;
                }
                None => {}
            }
        }

        ctx.egui.request_repaint_after(POLL_INTERVAL);

        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui::search_field(ui, &mut self.query, "Search the history", 220.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::danger_button(ui, "Clear all").clicked() && !self.entries.is_empty() {
                        if ctx.config.confirm_destructive {
                            self.pending = Some(Pending::ClearAll);
                            self.confirm.title = "Clear clipboard history".to_string();
                            self.confirm.message = "Remove every entry from the clipboard history?".to_string();
                            self.confirm.yes_label = "Clear".to_string();
                            self.confirm.open = true;
                        } else {
                            self.entries.clear();
                            self.dirty = true;
                        }
                    }
                    ui::badge(ui, &format!("{} entries", self.entries.len()), palette().muted);
                });
            });
            ui.add_space(4.0);
            if let Some(warning) = &self.warning {
                ui.label(RichText::new(warning).color(palette().warning));
                ui.add_space(4.0);
            }
            if !ctx.config.clipboard_history {
                ui.label(
                    RichText::new("History is not saved between runs. Enable it in Settings.")
                        .font(font(12.0, "medium"))
                        .color(palette().faint),
                );
                ui.add_space(4.0);
            }
            ui::scroll_area(ui, "clipboard_history", |ui| self.list_card(ui, ctx));
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ClipboardManager::default()));
}
