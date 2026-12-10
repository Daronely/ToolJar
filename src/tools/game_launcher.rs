//! Game Launcher: one click access to the library, with optional tuning
//! applied before the game starts.

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::config::GameEntry;
use crate::gaming;
use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::tools::game_library::persist;
use crate::ui;

#[derive(Default)]
pub struct GameLauncher {
    query: String,
    apply_profile: bool,
    last_started: Option<String>,
    previous_plan: Option<String>,
}

impl GameLauncher {
    fn ordered(games: &[GameEntry]) -> Vec<GameEntry> {
        let mut out: Vec<GameEntry> = games.iter().filter(|g| !g.hidden).cloned().collect();
        out.sort_by(|a, b| {
            b.favorite
                .cmp(&a.favorite)
                .then_with(|| b.last_played.cmp(&a.last_played))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        out
    }
}

impl Tool for GameLauncher {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "game-launcher",
            "Game Launcher",
            "Start your games with one click",
            "play",
            Tab::Gaming,
        )
        .with_keywords(&["launch", "run", "start", "play", "games"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let games = Self::ordered(&gaming::library(&ctx.config.gaming.games));
        let query = self.query.trim().to_lowercase();

        ui::scroll_area(ui, "game_launcher_scroll", |ui| {
            ui::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui::search_field(ui, &mut self.query, "Search games", 220.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui::switch(ui, &mut self.apply_profile);
                        ui.add_space(6.0);
                        ui.label(RichText::new("Apply gaming profile").font(font(12.0, "medium")).color(p.muted));
                    });
                });
                if self.apply_profile {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("The saved profile for the game is applied right before it starts.")
                            .font(font(11.0, "medium"))
                            .color(p.faint),
                    );
                }
                if let Some(name) = &self.last_started {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!("Started {name}")).font(font(12.0, "medium")).color(p.success),
                    );
                }
            });
            ui.add_space(10.0);

            let visible: Vec<&GameEntry> = games
                .iter()
                .filter(|g| query.is_empty() || g.name.to_lowercase().contains(&query))
                .collect();

            if visible.is_empty() {
                ui::card(ui, |ui| {
                    ui::empty_state(ui, "play", "Nothing to launch", "Open the Game Library to add games");
                });
                return;
            }

            let columns = ((ui.available_width() / 320.0).floor() as usize).clamp(1, 3);
            let gap = 10.0;
            let width = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
            for chunk in visible.chunks(columns) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for (index, game) in chunk.iter().enumerate() {
                        ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
                            let mut entry = (*game).clone();
                            let mut changed = false;
                            ui::card_response(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                                    ui.painter().rect_filled(rect, crate::theme::rounding(9), p.accent_softest());
                                    icons::paint_at(ui, rect.shrink(8.0), "gamepad-2", p.accent);
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(&entry.name).font(font(13.0, "semibold")).color(p.text));
                                        ui.label(
                                            RichText::new(if entry.source.is_empty() { "Unknown" } else { &entry.source })
                                                .font(font(11.0, "medium"))
                                                .color(p.faint),
                                        );
                                    });
                                });
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui::primary_button(ui, "Play").clicked() {
                                        if self.apply_profile {
                                            if let Some(profile) = ctx
                                                .config
                                                .gaming
                                                .profiles
                                                .iter()
                                                .find(|pr| pr.game_id == entry.id)
                                                .cloned()
                                            {
                                                if !profile.power_plan.is_empty() {
                                                    if self.previous_plan.is_none() {
                                                        self.previous_plan = gaming::active_power_plan();
                                                    }
                                                    if let Err(e) = gaming::set_power_plan(&profile.power_plan) {
                                                        ctx.toasts.warning(e);
                                                    }
                                                }
                                                for name in &profile.suspend {
                                                    if let Some(pid) = gaming::find_process(name) {
                                                        let _ = gaming::suspend(pid);
                                                    }
                                                }
                                            }
                                        }
                                        match gaming::launch(&entry) {
                                            Ok(()) => {
                                                entry.last_played = gaming::now();
                                                changed = true;
                                                self.last_started = Some(entry.name.clone());
                                                ctx.toasts.success(format!("Starting {}", entry.name));
                                            }
                                            Err(e) => ctx.toasts.error(e),
                                        }
                                    }
                                    let favorite = entry.favorite;
                                    if ui::icon_button_colored(
                                        ui,
                                        "star",
                                        if favorite { "Unfavorite" } else { "Favorite" },
                                        if favorite { Some(p.gold) } else { None },
                                    )
                                    .clicked()
                                    {
                                        entry.favorite = !favorite;
                                        changed = true;
                                    }
                                    if !entry.install_dir.is_empty()
                                        && ui::icon_button(ui, "folder-open", "Open install folder").clicked()
                                    {
                                        let _ = open::that_detached(&entry.install_dir);
                                    }
                                });
                            });
                            if changed {
                                persist(ctx.config, &entry);
                            }
                        });
                        if index + 1 < chunk.len() {
                            ui.add_space(gap);
                        }
                    }
                });
                ui.add_space(gap);
            }

            if self.previous_plan.is_some() {
                ui.add_space(4.0);
                if ui::secondary_button(ui, "Restore the previous power plan").clicked() {
                    if let Some(guid) = self.previous_plan.take() {
                        match gaming::set_power_plan(&guid) {
                            Ok(()) => ctx.toasts.success("Power plan restored"),
                            Err(e) => ctx.toasts.error(e),
                        }
                    }
                }
            }
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GameLauncher::default()));
}
