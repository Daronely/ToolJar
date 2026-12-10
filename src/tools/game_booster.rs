//! Game Booster: frees CPU time before a session by suspending background
//! work, switching the power plan and raising the priority of the game.

use std::time::Instant;

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::gaming;
use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::format_bytes;

/// Processes that must never be touched by the booster.
const PROTECTED: &[&str] = &[
    "system", "system idle process", "registry", "smss.exe", "csrss.exe", "wininit.exe", "services.exe",
    "lsass.exe", "svchost.exe", "explorer.exe", "dwm.exe", "fontdrvhost.exe", "sihost.exe", "taskhostw.exe",
    "spoolsv.exe", "audiodg.exe", "conhost.exe", "winlogon.exe", "memcompression", "tooljar.exe",
];

#[derive(Default)]
pub struct GameBooster {
    processes: Vec<(u32, String, f32, u64)>,
    refresh_at: Option<Instant>,
    plans: Vec<(String, String)>,
    selected_plan: Option<String>,
    suspended: Vec<(u32, String)>,
    target: Option<String>,
    profile_game: Option<String>,
    report: Vec<String>,
    failures: Vec<String>,
}

impl GameBooster {
    fn refresh(&mut self) {
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
        let mut list: Vec<(u32, String, f32, u64)> = sys
            .processes()
            .values()
            .map(|p| {
                (
                    p.pid().as_u32(),
                    p.name().to_string_lossy().to_string(),
                    p.cpu_usage(),
                    p.memory(),
                )
            })
            .filter(|(_, name, _, memory)| {
                !PROTECTED.iter().any(|p| name.eq_ignore_ascii_case(p)) && *memory > 20 * 1024 * 1024
            })
            .collect();
        list.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        list.truncate(30);
        self.processes = list;

        if self.plans.is_empty() {
            self.plans = gaming::power_plans();
            self.selected_plan = gaming::active_power_plan();
        }
    }
}

impl Tool for GameBooster {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "game-booster",
            "Game Booster",
            "Suspend background work and tune the system for a session",
            "rocket",
            Tab::Gaming,
        )
        .with_keywords(&["boost", "optimize", "priority", "power plan", "suspend"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        if self.refresh_at.map(|t| t.elapsed().as_secs() > 3).unwrap_or(true) {
            self.refresh_at = Some(Instant::now());
            self.refresh();
        }

        ui::scroll_area(ui, "game_booster_scroll", |ui| {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Session");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Game process").font(font(12.0, "medium")).color(p.muted));
                    let current = self.target.clone().unwrap_or_else(|| "Optional".to_string());
                    egui::ComboBox::from_id_salt("booster_target")
                        .selected_text(current)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.target, None, "Optional");
                            for (pid, name, _, _) in &self.processes {
                                ui.selectable_value(&mut self.target, Some(name.clone()), format!("{name}  ({pid})"));
                            }
                        });
                    ui.add_space(8.0);
                    ui.label(RichText::new("Power plan").font(font(12.0, "medium")).color(p.muted));
                    let plan_label = self
                        .selected_plan
                        .as_ref()
                        .and_then(|guid| self.plans.iter().find(|(g, _)| g == guid))
                        .map(|(_, name)| name.clone())
                        .unwrap_or_else(|| "Keep current".to_string());
                    egui::ComboBox::from_id_salt("booster_plan")
                        .selected_text(plan_label)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.selected_plan, None, "Keep current");
                            for (guid, name) in &self.plans {
                                ui.selectable_value(&mut self.selected_plan, Some(guid.clone()), name.clone());
                            }
                        });
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Gaming profile").font(font(12.0, "medium")).color(p.muted));
                    let games = gaming::library(&ctx.config.gaming.games);
                    let current = self
                        .profile_game
                        .as_ref()
                        .and_then(|id| games.iter().find(|g| &g.id == id))
                        .map(|g| g.name.clone())
                        .unwrap_or_else(|| "None".to_string());
                    egui::ComboBox::from_id_salt("booster_profile")
                        .selected_text(current)
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.profile_game, None, "None");
                            for game in &games {
                                if ctx.config.gaming.profiles.iter().any(|p| p.game_id == game.id) {
                                    ui.selectable_value(&mut self.profile_game, Some(game.id.clone()), &game.name);
                                }
                            }
                        });
                });
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui::primary_button(ui, "Boost now").clicked() {
                        self.report.clear();
                        self.failures.clear();
                        if let Some(guid) = self.selected_plan.clone() {
                            match gaming::set_power_plan(&guid) {
                                Ok(()) => self.report.push("Power plan switched".to_string()),
                                Err(e) => self.failures.push(e),
                            }
                        }
                        for name in ctx.config.gaming.default_suspend.clone() {
                            if let Some(pid) = gaming::find_process(&name) {
                                match gaming::suspend(pid) {
                                    Ok(()) => {
                                        self.suspended.push((pid, name.clone()));
                                        self.report.push(format!("Suspended {name}"));
                                    }
                                    Err(e) => self.failures.push(format!("{name}: {e}")),
                                }
                            }
                        }
                        if let Some(target) = self.target.clone() {
                            if let Some(pid) = gaming::find_process(&target) {
                                match gaming::set_priority(pid, "High") {
                                    Ok(()) => self.report.push(format!("{target} set to high priority")),
                                    Err(e) => self.failures.push(e),
                                }
                                // Apply the saved profile of the selected game.
                                if let Some(game_id) = self.profile_game.clone() {
                                    if let Some(profile) =
                                        ctx.config.gaming.profiles.iter().find(|p| p.game_id == game_id).cloned()
                                    {
                                        let report = gaming::apply_profile(&profile, pid);
                                        self.report.extend(report.applied);
                                        self.failures.extend(report.failed);
                                    }
                                }
                            }
                        }
                        if self.report.is_empty() && self.failures.is_empty() {
                            ctx.toasts.info("Nothing to boost");
                        }
                    }
                    if ui::secondary_button(ui, "Resume everything").clicked() {
                        let mut resumed = 0;
                        for (pid, name) in self.suspended.drain(..) {
                            if gaming::resume(pid).is_ok() {
                                resumed += 1;
                            } else {
                                self.failures.push(format!("could not resume {name}"));
                            }
                        }
                        ctx.toasts.success(format!("Resumed {resumed} process(es)"));
                    }
                    if ui::secondary_button(ui, "Refresh").clicked() {
                        self.refresh();
                    }
                });
                if !self.report.is_empty() {
                    ui.add_space(8.0);
                    for line in &self.report {
                        ui.label(RichText::new(line).font(font(12.0, "medium")).color(p.success));
                    }
                }
                for line in &self.failures {
                    ui.label(RichText::new(line).font(font(12.0, "medium")).color(p.danger));
                }
            });
            ui.add_space(12.0);

            ui::card_flush(ui, |ui| {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Background processes").font(font(14.0, "semibold")).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("Tick the ones the booster should suspend")
                                .font(font(11.0, "medium"))
                                .color(p.faint),
                        );
                    });
                });
                ui.add_space(6.0);

                if self.processes.is_empty() {
                    ui::empty_state(ui, "rocket", "No background work", "Nothing heavy is running right now");
                    return;
                }

                for (pid, name, cpu, memory) in self.processes.clone() {
                    let mut selected = ctx.config.gaming.default_suspend.iter().any(|n| n == &name);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::hover());
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, crate::theme::rounding(0), p.card_hover);
                    }
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(4.0)));
                    child.horizontal(|ui| {
                        if ui.checkbox(&mut selected, "").changed() {
                            let list = &mut ctx.config.gaming.default_suspend;
                            if selected {
                                if !list.contains(&name) {
                                    list.push(name.clone());
                                }
                            } else {
                                list.retain(|n| n != &name);
                            }
                        }
                        ui.add_space(4.0);
                        icons::show(ui, "package", 14.0, p.muted);
                        ui.add_space(4.0);
                        ui.add_sized(
                            Vec2::new((rect.width() * 0.42).max(120.0), 18.0),
                            egui::Label::new(RichText::new(&name).font(font(13.0, "medium")).color(p.text)),
                        );
                        ui.add_sized(
                            Vec2::new(60.0, 18.0),
                            egui::Label::new(RichText::new(format!("{cpu:.0}%")).font(font(12.0, "medium")).color(p.muted)),
                        );
                        ui.add_sized(
                            Vec2::new(90.0, 18.0),
                            egui::Label::new(
                                RichText::new(format_bytes(memory)).font(font(12.0, "medium")).color(p.muted),
                            ),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Suspend").on_hover_text("Freeze this process").clicked() {
                                match gaming::suspend(pid) {
                                    Ok(()) => {
                                        self.suspended.push((pid, name.clone()));
                                        ctx.toasts.success(format!("Suspended {name}"));
                                    }
                                    Err(e) => ctx.toasts.error(e),
                                }
                            }
                        });
                    });
                }
                ui.add_space(6.0);
            });
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GameBooster::default()));
}
