//! Game Library: detects installed games, groups them and keeps the user's
//! own categories, favourites and manual entries.

use std::time::Instant;

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::config::GameEntry;
use crate::gaming;
use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

pub struct GameLibrary {
    query: String,
    source: Option<String>,
    favorites_only: bool,
    show_hidden: bool,
    selected: Option<String>,
    scan_job: Job<()>,
    size_job: Job<(String, u64)>,
    size_for: Option<String>,
    sizes: std::collections::HashMap<String, u64>,
    tag_input: String,
    add_open: bool,
    add_name: String,
    add_launch: String,
    add_dir: String,
    last_refresh: Option<Instant>,
    launched: Option<String>,
}

impl Default for GameLibrary {
    fn default() -> Self {
        Self {
            query: String::new(),
            source: None,
            favorites_only: false,
            show_hidden: false,
            selected: None,
            scan_job: Job::default(),
            size_job: Job::default(),
            size_for: None,
            sizes: std::collections::HashMap::new(),
            tag_input: String::new(),
            add_open: false,
            add_name: String::new(),
            add_launch: String::new(),
            add_dir: String::new(),
            last_refresh: None,
            launched: None,
        }
    }
}

/// Write an entry back into the configuration so the change survives a restart.
pub fn persist(config: &mut crate::config::AppConfig, entry: &GameEntry) {
    let games = &mut config.gaming.games;
    if let Some(slot) = games.iter_mut().find(|g| g.id == entry.id) {
        *slot = entry.clone();
    } else {
        games.push(entry.clone());
    }
}

impl GameLibrary {
    fn sources(games: &[GameEntry]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for game in games {
            if !game.source.is_empty() && !out.contains(&game.source) {
                out.push(game.source.clone());
            }
        }
        out.sort();
        out
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let egui_ctx = ctx.clone();
        self.scan_job = Job::spawn(&egui_ctx, move || {
            gaming::rescan();
            gaming::detected();
        });
    }

    fn visible(&self, games: &[GameEntry]) -> Vec<GameEntry> {
        let query = self.query.trim().to_lowercase();
        games
            .iter()
            .filter(|g| !g.hidden || self.show_hidden)
            .filter(|g| !self.favorites_only || g.favorite)
            .filter(|g| self.source.as_ref().map(|s| &g.source == s).unwrap_or(true))
            .filter(|g| {
                query.is_empty()
                    || g.name.to_lowercase().contains(&query)
                    || g.tags.iter().any(|t| t.to_lowercase().contains(&query))
                    || g.source.to_lowercase().contains(&query)
            })
            .cloned()
            .collect()
    }

    fn detail(&mut self, ui: &mut Ui, ctx: &mut ToolCtx, game: &GameEntry) {
        let p = palette();
        let mut entry = game.clone();
        let mut changed = false;

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::hover());
                ui.painter().rect_filled(rect, crate::theme::rounding(10), p.accent_softest());
                icons::paint_at(ui, rect.shrink(9.0), "gamepad-2", p.accent);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&entry.name).font(font(15.0, "semibold")).color(p.text));
                    ui.label(
                        RichText::new(if entry.source.is_empty() { "Unknown source" } else { &entry.source })
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                });
            });
            ui.add_space(10.0);

            ui::kv_row(ui, "Launch target", &crate::util::truncate_middle(&entry.launch, 46));
            if !entry.install_dir.is_empty() {
                ui::kv_row(ui, "Folder", &crate::util::truncate_middle(&entry.install_dir, 46));
            }
            let size = self.sizes.get(&entry.id).copied();
            ui::kv_row(
                ui,
                "Size",
                &match size {
                    Some(bytes) => crate::util::format_bytes(bytes),
                    None => "not measured".to_string(),
                },
            );
            if entry.last_played > 0 {
                ui::kv_row(ui, "Last played", &format_relative(entry.last_played));
            }

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui::primary_button(ui, "Play").clicked() {
                    match gaming::launch(&entry) {
                        Ok(()) => {
                            entry.last_played = gaming::now();
                            changed = true;
                            self.launched = Some(entry.name.clone());
                            ctx.toasts.success(format!("Starting {}", entry.name));
                        }
                        Err(e) => ctx.toasts.error(e),
                    }
                }
                if ui::secondary_button(ui, "Measure size").clicked() && !self.size_job.is_running() {
                    let dir = entry.install_dir.clone();
                    if dir.is_empty() {
                        ctx.toasts.warning("This game has no install folder");
                    } else {
                        let id = entry.id.clone();
                        let egui_ctx = ctx.egui.clone();
                        self.size_for = Some(id.clone());
                        self.size_job = Job::spawn(&egui_ctx, move || {
                            (id.clone(), gaming::dir_size(std::path::Path::new(&dir), 400_000))
                        });
                    }
                }
                if !entry.install_dir.is_empty() && ui::secondary_button(ui, "Open folder").clicked() {
                    let _ = open::that_detached(&entry.install_dir);
                }
                let favorite = entry.favorite;
                if ui::secondary_button(ui, if favorite { "Unfavorite" } else { "Favorite" }).clicked() {
                    entry.favorite = !favorite;
                    changed = true;
                }
                if ui::secondary_button(ui, if entry.hidden { "Unhide" } else { "Hide" }).clicked() {
                    entry.hidden = !entry.hidden;
                    changed = true;
                }
            });

            ui.add_space(10.0);
            ui::card_title(ui, "Categories");
            ui.add_space(4.0);
            if entry.tags.is_empty() {
                ui.label(RichText::new("No category yet").font(font(12.0, "medium")).color(p.faint));
            } else {
                ui.horizontal_wrapped(|ui| {
                    let mut remove = None;
                    for (index, tag) in entry.tags.iter().enumerate() {
                        ui::badge(ui, tag, p.accent);
                        let resp = ui.small_button("x");
                        if resp.on_hover_text("Remove category").clicked() {
                            remove = Some(index);
                        }
                    }
                    if let Some(index) = remove {
                        entry.tags.remove(index);
                        changed = true;
                    }
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.tag_input)
                        .hint_text("Add a category")
                        .desired_width(ui.available_width() - 90.0),
                );
                if (ui::secondary_button(ui, "Add").clicked() || resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    && !self.tag_input.trim().is_empty()
                {
                    let tag = self.tag_input.trim().to_string();
                    if !entry.tags.contains(&tag) {
                        entry.tags.push(tag);
                        changed = true;
                    }
                    self.tag_input.clear();
                }
            });
        });

        if changed {
            persist(ctx.config, &entry);
        }
    }

    fn add_window(&mut self, ctx: &egui::Context, config: &mut crate::config::AppConfig, toasts: &mut crate::tool::Toasts) {
        let p = palette();
        let mut open = self.add_open;
        egui::Window::new("Add a game")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(380.0);
                ui::labeled_input(ui, "Name", &mut self.add_name, "My game");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Executable").font(font(12.0, "medium")).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut self.add_launch).desired_width(260.0));
                    });
                    if ui::secondary_button(ui, "Browse").clicked() {
                        if let Some(path) = rfd::FileDialog::new().add_filter("Executables", &["exe", "lnk", "bat"]).pick_file() {
                            self.add_launch = path.to_string_lossy().to_string();
                            if self.add_dir.is_empty() {
                                if let Some(parent) = path.parent() {
                                    self.add_dir = parent.to_string_lossy().to_string();
                                }
                            }
                            if self.add_name.trim().is_empty() {
                                self.add_name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                            }
                        }
                    }
                });
                ui.add_space(6.0);
                ui::labeled_input(ui, "Install folder (optional)", &mut self.add_dir, "C:\\Games\\My game");

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui::primary_button(ui, "Add").clicked() {
                            let name = self.add_name.trim().to_string();
                            if name.is_empty() {
                                toasts.warning("Give the game a name first");
                            } else {
                                let id = format!("manual:{}", name.to_lowercase().replace(' ', "-"));
                                let entry = GameEntry {
                                    id,
                                    name,
                                    launch: self.add_launch.trim().to_string(),
                                    install_dir: self.add_dir.trim().to_string(),
                                    source: "Manual".to_string(),
                                    ..Default::default()
                                };
                                persist(config, &entry);
                                self.selected = Some(entry.id);
                                self.add_name.clear();
                                self.add_launch.clear();
                                self.add_dir.clear();
                                self.add_open = false;
                                toasts.success("Game added to the library");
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

fn format_relative(timestamp: u64) -> String {
    let now = gaming::now();
    let delta = now.saturating_sub(timestamp);
    if delta < 60 {
        "just now".to_string()
    } else if delta < 3600 {
        format!("{} minute(s) ago", delta / 60)
    } else if delta < 86_400 {
        format!("{} hour(s) ago", delta / 3600)
    } else {
        format!("{} day(s) ago", delta / 86_400)
    }
}

impl Tool for GameLibrary {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "game-library",
            "Game Library",
            "Detect installed games and organise them",
            "library",
            Tab::Gaming,
        )
        .with_keywords(&["games", "steam", "epic", "gog", "library", "collection"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();

        if let Some(()) = self.scan_job.poll() {
            self.last_refresh = Some(Instant::now());
            ctx.toasts.success("Library rescanned");
        }
        if let Some((id, bytes)) = self.size_job.poll() {
            self.sizes.insert(id, bytes);
            self.size_for = None;
        }

        let games = gaming::library(&ctx.config.gaming.games);
        let visible = self.visible(&games);
        if self.selected.as_ref().map(|id| !games.iter().any(|g| &g.id == id)).unwrap_or(false) {
            self.selected = None;
        }
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| games.iter().find(|g| &g.id == id))
            .cloned();

        ui::scroll_area(ui, "game_library_scroll", |ui| {
            // Toolbar
            ui::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui::search_field(ui, &mut self.query, "Search games", 220.0);
                    if ui::secondary_button(ui, "Rescan").clicked() {
                        self.start_scan(ctx.egui);
                    }
                    if ui::secondary_button(ui, "Add game").clicked() {
                        self.add_open = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut show_hidden = self.show_hidden;
                        if ui.checkbox(&mut show_hidden, "Hidden").changed() {
                            self.show_hidden = show_hidden;
                        }
                        let mut favorites = self.favorites_only;
                        if ui.checkbox(&mut favorites, "Favorites").changed() {
                            self.favorites_only = favorites;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let sources = Self::sources(&games);
                    let mut chip = |ui: &mut Ui, label: &str, value: Option<String>| {
                        let selected = self.source == value;
                        let text = RichText::new(label).color(if selected { p.on_accent } else { p.muted });
                        let resp = ui.add(
                            egui::Button::new(text)
                                .fill(if selected { p.accent } else { p.card })
                                .rounding(crate::theme::rounding(14)),
                        );
                        if resp.clicked() {
                            self.source = value;
                        }
                    };
                    chip(ui, "All", None);
                    for source in sources {
                        chip(ui, &source, Some(source.clone()));
                    }
                });
            });
            ui.add_space(10.0);

            if let Some(name) = &self.launched {
                ui.label(RichText::new(format!("Started {name}")).font(font(12.0, "medium")).color(p.success));
                ui.add_space(6.0);
            }

            let wide = ui.available_width() > 860.0;
            if wide {
                ui.horizontal_top(|ui| {
                    let list_width = (ui.available_width() * 0.52).max(300.0);
                    ui.allocate_ui_with_layout(Vec2::new(list_width, 0.0), Layout::top_down(Align::Min), |ui| {
                        self.list(ui, &visible);
                    });
                    ui.add_space(10.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 0.0),
                        Layout::top_down(Align::Min),
                        |ui| match &selected {
                            Some(game) => self.detail(ui, ctx, game),
                            None => ui::card(ui, |ui| {
                                ui::empty_state(ui, "gamepad-2", "Select a game", "Pick a game to see its details");
                            }),
                        },
                    );
                });
            } else {
                self.list(ui, &visible);
                if let Some(game) = &selected {
                    ui.add_space(10.0);
                    self.detail(ui, ctx, game);
                }
            }
        });

        if self.add_open {
            self.add_window(ctx.egui, ctx.config, ctx.toasts);
        }
    }
}

impl GameLibrary {
    fn list(&mut self, ui: &mut Ui, games: &[GameEntry]) {
        let p = palette();
        if games.is_empty() {
            ui::card(ui, |ui| {
                ui::empty_state(
                    ui,
                    "gamepad-2",
                    "No games found",
                    "Install a game or add one manually with the button above",
                );
            });
            return;
        }
        ui::card_flush(ui, |ui| {
            for game in games {
                let active = self.selected.as_ref() == Some(&game.id);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if active {
                    ui.painter().rect_filled(rect, crate::theme::rounding(0), p.accent_soft());
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, crate::theme::rounding(0), p.card_hover);
                }
                let icon_rect = egui::Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.center().y - 8.0), Vec2::splat(16.0));
                icons::paint_at(ui, icon_rect, "gamepad-2", if active { p.accent } else { p.muted });
                let name_galley = ui.painter().layout(
                    game.name.clone(),
                    font(13.0, if active { "semibold" } else { "medium" }),
                    p.text,
                    rect.width() - 150.0,
                );
                ui.painter().galley(
                    egui::pos2(rect.left() + 38.0, rect.center().y - name_galley.size().y / 2.0),
                    name_galley,
                    p.text,
                );
                let tag_text = if game.tags.is_empty() { game.source.clone() } else { game.tags.join(", ") };
                let tag_galley = ui.painter().layout_no_wrap(tag_text, font(11.0, "medium"), p.faint);
                ui.painter().galley(
                    egui::pos2(rect.right() - tag_galley.size().x - (if game.favorite { 30.0 } else { 14.0 }), rect.center().y - tag_galley.size().y / 2.0),
                    tag_galley,
                    p.faint,
                );
                if game.favorite {
                    icons::paint_at(
                        ui,
                        egui::Rect::from_min_size(egui::pos2(rect.right() - 26.0, rect.center().y - 7.0), Vec2::splat(14.0)),
                        "star",
                        p.warning,
                    );
                }
                if resp.clicked() {
                    self.selected = Some(game.id.clone());
                }
            }
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GameLibrary::default()));
}
