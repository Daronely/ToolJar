//! Gaming Profiles: per game tuning saved in the configuration and applied by
//! the launcher and the booster.

use egui::{Align, Layout, RichText, Ui, Vec2};

use crate::config::GameProfile;
use crate::gaming;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

pub struct GamingProfiles {
    selected_game: Option<String>,
    suspend_input: String,
    kill_input: String,
    plans: Vec<(String, String)>,
}

impl Default for GamingProfiles {
    fn default() -> Self {
        Self {
            selected_game: None,
            suspend_input: String::new(),
            kill_input: String::new(),
            plans: gaming::power_plans(),
        }
    }
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split([',', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

impl GamingProfiles {
    fn profile_for(config: &crate::config::AppConfig, game_id: &str) -> GameProfile {
        config
            .gaming
            .profiles
            .iter()
            .find(|p| p.game_id == game_id)
            .cloned()
            .unwrap_or_else(|| GameProfile { game_id: game_id.to_string(), ..Default::default() })
    }

    fn store(config: &mut crate::config::AppConfig, profile: GameProfile) {
        if let Some(slot) = config.gaming.profiles.iter_mut().find(|p| p.game_id == profile.game_id) {
            *slot = profile;
        } else {
            config.gaming.profiles.push(profile);
        }
    }
}

impl Tool for GamingProfiles {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "gaming-profiles",
            "Gaming Profiles",
            "Per game priority, affinity and power settings",
            "sliders-horizontal",
            Tab::Gaming,
        )
        .with_keywords(&["profile", "settings", "priority", "affinity", "power"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let games = gaming::library(&ctx.config.gaming.games);
        if self.plans.is_empty() {
            self.plans = gaming::power_plans();
        }

        ui::scroll_area(ui, "gaming_profiles_scroll", |ui| {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Game");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let current = self
                        .selected_game
                        .as_ref()
                        .and_then(|id| games.iter().find(|g| &g.id == id))
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| "Select a game".to_string());
                    egui::ComboBox::from_id_salt("profile_game")
                        .selected_text(current)
                        .width(280.0)
                        .show_ui(ui, |ui| {
                            for game in &games {
                                ui.selectable_value(&mut self.selected_game, Some(game.id.clone()), &game.name);
                            }
                        });
                    if ui::secondary_button(ui, "Refresh plans").clicked() {
                        self.plans = gaming::power_plans();
                    }
                });
                if games.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("No game was detected. Add one in the Game Library first.")
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                }
            });
            ui.add_space(12.0);

            let Some(game_id) = self.selected_game.clone() else {
                ui::card(ui, |ui| {
                    ui::empty_state(ui, "sliders-horizontal", "No game selected", "Pick a game to edit its profile");
                });
                return;
            };
            let mut profile = Self::profile_for(ctx.config, &game_id);

            ui::card(ui, |ui| {
                ui::card_title(ui, "Tuning");
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(150.0, 24.0), egui::Label::new(RichText::new("Priority").color(p.text)));
                    egui::ComboBox::from_id_salt("profile_priority")
                        .selected_text(profile.priority.clone())
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for class in gaming::priority_classes() {
                                ui.selectable_value(&mut profile.priority, class.to_string(), class);
                            }
                        });
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(150.0, 24.0), egui::Label::new(RichText::new("CPU cores").color(p.text)));
                    ui.add(egui::Slider::new(&mut profile.affinity_cores, 0..=64).suffix(" (0 = all)"));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(150.0, 24.0), egui::Label::new(RichText::new("Power plan").color(p.text)));
                    let label = self
                        .plans
                        .iter()
                        .find(|(guid, _)| guid == &profile.power_plan)
                        .map(|(_, name)| name.clone())
                        .unwrap_or_else(|| "Keep current".to_string());
                    egui::ComboBox::from_id_salt("profile_plan")
                        .selected_text(label)
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut profile.power_plan, String::new(), "Keep current");
                            for (guid, name) in &self.plans {
                                ui.selectable_value(&mut profile.power_plan, guid.clone(), name.clone());
                            }
                        });
                });
                ui.add_space(8.0);
                ui::labeled_input(
                    ui,
                    "Suspend while playing (process names, comma separated)",
                    &mut self.suspend_input,
                    "chrome.exe, spotify.exe",
                );
                ui.add_space(6.0);
                ui::labeled_input(
                    ui,
                    "Close while playing (process names, comma separated)",
                    &mut self.kill_input,
                    "OneDrive.exe",
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui::primary_button(ui, "Save profile").clicked() {
                        profile.suspend = split_list(&self.suspend_input);
                        profile.kill = split_list(&self.kill_input);
                        Self::store(ctx.config, profile.clone());
                        ctx.toasts.success("Profile saved");
                    }
                    if ui::secondary_button(ui, "Clear").clicked() {
                        ctx.config.gaming.profiles.retain(|p| p.game_id != game_id);
                        self.suspend_input.clear();
                        self.kill_input.clear();
                        ctx.toasts.info("Profile removed");
                    }
                });
            });

            // Keep the text fields in sync with the stored profile.
            let stored = Self::profile_for(ctx.config, &game_id);
            if self.suspend_input.is_empty() && !stored.suspend.is_empty() {
                self.suspend_input = stored.suspend.join(", ");
            }
            if self.kill_input.is_empty() && !stored.kill.is_empty() {
                self.kill_input = stored.kill.join(", ");
            }

            ui.add_space(12.0);
            ui::card(ui, |ui| {
                ui::card_title(ui, "Saved profiles");
                ui.add_space(6.0);
                if ctx.config.gaming.profiles.is_empty() {
                    ui.label(RichText::new("No profile saved yet.").font(font(12.0, "medium")).color(p.muted));
                } else {
                    let rows: Vec<(String, String)> = ctx
                        .config
                        .gaming
                        .profiles
                        .iter()
                        .map(|profile| {
                            let name = games
                                .iter()
                                .find(|g| g.id == profile.game_id)
                                .map(|g| g.name.clone())
                                .unwrap_or_else(|| profile.game_id.clone());
                            (
                                name,
                                format!(
                                    "{} priority, {} core(s), {} suspended",
                                    profile.priority,
                                    profile.affinity_cores,
                                    profile.suspend.len()
                                ),
                            )
                        })
                        .collect();
                    for (name, summary) in rows {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(name).font(font(13.0, "semibold")).color(p.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(summary).font(font(11.0, "medium")).color(p.faint));
                            });
                        });
                        ui::soft_separator(ui);
                    }
                }
            });
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GamingProfiles::default()));
}
