//! Storage Manager: measures how much disk space the installed games use.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::gaming;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::format_bytes;

pub struct GameStorage {
    sizes: Vec<(String, String, u64)>,
    job: Job<Vec<(String, String, u64)>>,
    progress: Arc<AtomicUsize>,
    total: usize,
}

impl Default for GameStorage {
    fn default() -> Self {
        Self {
            sizes: Vec::new(),
            job: Job::default(),
            progress: Arc::new(AtomicUsize::new(0)),
            total: 0,
        }
    }
}

impl GameStorage {
    fn start(&mut self, ctx: &egui::Context, games: Vec<(String, String, String)>) {
        if self.job.is_running() {
            return;
        }
        self.total = games.len();
        self.progress.store(0, Ordering::Relaxed);
        let progress = self.progress.clone();
        let egui_ctx = ctx.clone();
        self.job = Job::spawn(&egui_ctx, move || {
            let mut out = Vec::new();
            for (id, name, dir) in games {
                progress.fetch_add(1, Ordering::Relaxed);
                if dir.trim().is_empty() {
                    out.push((id, name, 0));
                    continue;
                }
                let bytes = gaming::dir_size(std::path::Path::new(&dir), 600_000);
                out.push((id, name, bytes));
            }
            out
        });
    }
}

impl Tool for GameStorage {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "game-storage",
            "Storage Manager",
            "See how much disk space each game uses",
            "hard-drive",
            Tab::Gaming,
        )
        .with_keywords(&["storage", "disk", "size", "space", "games"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let library = gaming::library(&ctx.config.gaming.games);

        if let Some(result) = self.job.poll() {
            self.sizes = result;
            self.sizes.sort_by(|a, b| b.2.cmp(&a.2));
        }

        ui::scroll_area(ui, "game_storage_scroll", |ui| {
            ui::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui::card_title(ui, "Game storage");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let running = self.job.is_running();
                        if ui::primary_button(ui, if running { "Scanning..." } else { "Scan games" }).clicked() {
                            let games: Vec<(String, String, String)> = library
                                .iter()
                                .map(|g| (g.id.clone(), g.name.clone(), g.install_dir.clone()))
                                .collect();
                            self.start(ctx.egui, games);
                        }
                    });
                });
                if self.job.is_running() {
                    let done = self.progress.load(Ordering::Relaxed);
                    ui.add_space(6.0);
                    ui::progress_bar(ui, done as f32 / self.total.max(1) as f32, p.accent);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Measured {done} of {}", self.total))
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                }
                if !self.sizes.is_empty() {
                    let total: u64 = self.sizes.iter().map(|s| s.2).sum();
                    ui.add_space(6.0);
                    ui::kv_row(ui, "Total measured", &format_bytes(total));
                    ui::kv_row(ui, "Games", &self.sizes.len().to_string());
                }
            });
            ui.add_space(12.0);

            // Drives
            let snap = ctx.stats.snapshot();
            ui::card(ui, |ui| {
                ui::card_title(ui, "Drives");
                ui.add_space(6.0);
                for disk in snap.disks.iter().filter(|d| d.total > 0) {
                    let used = disk.used();
                    let fraction = used as f32 / disk.total as f32;
                    ui.horizontal(|ui| {
                        let label = format!("{} {}", disk.mount, disk.file_system);
                        ui.add_sized(
                            Vec2::new(110.0, 18.0),
                            egui::Label::new(
                                RichText::new(crate::util::truncate_middle(&label, 16))
                                    .font(font(12.0, "medium"))
                                    .color(p.text),
                            ),
                        )
                        .on_hover_text(&disk.name);
                        let bar_width = (ui.available_width() - 160.0).max(40.0);
                        ui::progress_bar_width(ui, fraction, if fraction > 0.9 { p.danger } else { p.accent }, bar_width);
                        ui.add_sized(
                            Vec2::new(150.0, 18.0),
                            egui::Label::new(
                                RichText::new(format!("{} free of {}", format_bytes(disk.available), format_bytes(disk.total)))
                                    .font(font(11.0, "medium"))
                                    .color(p.muted),
                            ),
                        );
                    });
                }
            });
            ui.add_space(12.0);

            if self.sizes.is_empty() {
                ui::card(ui, |ui| {
                    ui::empty_state(ui, "hard-drive", "Nothing measured yet", "Press Scan games to measure the install folders");
                });
                return;
            }

            ui::card_flush(ui, |ui| {
                let biggest = self.sizes.first().map(|s| s.2).unwrap_or(1).max(1);
                for (index, (_, name, bytes)) in self.sizes.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::hover());
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, crate::theme::rounding(0), p.card_hover);
                    }
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(4.0)));
                    child.horizontal(|ui| {
                        ui.add_sized(
                            Vec2::new(26.0, 18.0),
                            egui::Label::new(RichText::new(format!("{index}.")).font(font(11.0, "medium")).color(p.faint)),
                        );
                        ui.add_sized(
                            Vec2::new((rect.width() * 0.38).max(120.0), 18.0),
                            egui::Label::new(RichText::new(name).font(font(13.0, "medium")).color(p.text)),
                        );
                        let bar_width = (ui.available_width() - 100.0).max(40.0);
                        ui::progress_bar_width(ui, *bytes as f32 / biggest as f32, p.accent, bar_width);
                        ui.add_sized(
                            Vec2::new(90.0, 18.0),
                            egui::Label::new(
                                RichText::new(format_bytes(*bytes)).font(font(12.0, "semibold")).color(p.text),
                            ),
                        );
                    });
                }
            });
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GameStorage::default()));
}
