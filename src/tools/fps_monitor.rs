//! FPS Monitor: frame rate and frame time of a game, of the ToolJar window and
//! of the display, plus the always-on-top counter.
//!
//! Windows only reports how often another process presents a frame through
//! Event Tracing, which needs administrator rights. When ToolJar is elevated
//! the trace session measures the selected game; otherwise the tool reports
//! the ToolJar window and says plainly what is missing.

use std::time::Instant;

use egui::{RichText, Sense, Ui, Vec2};

use crate::config::OverlayCorner;
use crate::fps;
use crate::icons;
use crate::registry::Registry;
use crate::tabs::dashboard::responsive_grid;
use crate::theme::{font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::format_bytes;

const SAMPLES: usize = 120;

pub struct FpsMonitor {
    frame_times: Vec<f32>,
    processes: Vec<(u32, String, f32, u64)>,
    refresh_at: Option<Instant>,
    refresh_rate: Option<u32>,
    gpu_usage: Option<f32>,
    target: Option<u32>,
    status: Option<String>,
}

impl Default for FpsMonitor {
    fn default() -> Self {
        Self {
            frame_times: Vec::new(),
            processes: Vec::new(),
            refresh_at: None,
            refresh_rate: display_refresh_rate(),
            gpu_usage: None,
            target: fps::target(),
            status: None,
        }
    }
}

#[cfg(windows)]
fn display_refresh_rate() -> Option<u32> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, VREFRESH};
    unsafe {
        let dc = GetDC(HWND::default());
        if dc.is_invalid() {
            return None;
        }
        let rate = GetDeviceCaps(dc, VREFRESH);
        let _ = ReleaseDC(HWND::default(), dc);
        if rate > 1 {
            Some(rate as u32)
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
fn display_refresh_rate() -> Option<u32> {
    None
}

impl FpsMonitor {
    fn refresh_processes(&mut self) {
        let mut sys = sysinfo::System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
        let mut list: Vec<(u32, String, f32, u64)> = sys
            .processes()
            .values()
            .filter(|p| p.memory() > 64 * 1024 * 1024)
            .map(|p| {
                (
                    p.pid().as_u32(),
                    p.name().to_string_lossy().to_string(),
                    p.cpu_usage(),
                    p.memory(),
                )
            })
            .collect();
        list.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        list.truncate(40);
        self.processes = list;
        self.gpu_usage = crate::gaming::gpu_info().first().and_then(|g| g.usage);
    }

    fn tile(ui: &mut Ui, icon: &str, label: &str, value: &str, sub: &str, color: egui::Color32) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                ui.painter().rect_filled(rect, crate::theme::rounding(8), crate::theme::mix(p.card, color, 0.18));
                icons::paint_at(ui, rect.shrink(6.0), icon, color);
                ui.add_space(2.0);
                ui.label(RichText::new(label).font(font(12.0, "medium")).color(p.muted));
            });
            ui.add_space(6.0);
            ui.label(RichText::new(value).font(font(20.0, "semibold")).color(p.text));
            ui.label(RichText::new(sub).font(font(11.0, "medium")).color(p.faint));
        });
    }
}

impl Tool for FpsMonitor {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "fps-monitor",
            "FPS Monitor",
            "Frame rate, frame time and the always-on-top counter",
            "gauge",
            Tab::Gaming,
        )
        .with_keywords(&["fps", "frame", "frametime", "overlay", "performance", "counter"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        if self.target != fps::target() {
            fps::set_target(self.target);
        }
        if self.refresh_at.map(|t| t.elapsed().as_secs() > 2).unwrap_or(true) {
            self.refresh_at = Some(Instant::now());
            self.refresh_processes();
        }

        let game = fps::sample();
        let own = fps::self_sample();
        let (current, source) = match game {
            Some(sample) => (sample, "measured from the game"),
            None => (own, "ToolJar window"),
        };
        if current.frame_ms > 0.0 {
            self.frame_times.push(current.frame_ms);
            if self.frame_times.len() > SAMPLES {
                self.frame_times.remove(0);
            }
        }

        let elevated = crate::dns::is_elevated();
        let running = fps::is_running();

        ui::scroll_area(ui, "fps_monitor_scroll", |ui| {
            let tiles = [
                (
                    "gauge",
                    "Frames per second",
                    format!("{:.0}", current.fps),
                    source.to_string(),
                    p.accent,
                ),
                (
                    "timer",
                    "Frame time",
                    format!("{:.2} ms", current.frame_ms),
                    "mean time between frames".to_string(),
                    p.success,
                ),
                (
                    "trending-up",
                    "Frames counted",
                    format!("{}", current.frames),
                    if running { "since the session started".to_string() } else { "ToolJar window".to_string() },
                    p.warning,
                ),
                (
                    "monitor",
                    "Display refresh",
                    self.refresh_rate.map(|r| format!("{r} Hz")).unwrap_or_else(|| "unknown".to_string()),
                    "reported by the driver".to_string(),
                    p.muted,
                ),
            ];
            responsive_grid(ui, 200.0, tiles.len(), |ui, index| {
                let (icon, label, value, sub, color) = &tiles[index];
                Self::tile(ui, icon, label, value, sub, *color);
            });
            ui.add_space(12.0);

            // Game measurement
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    icons::show(ui, "gauge", 16.0, p.accent);
                    ui.add_space(4.0);
                    ui::card_title(ui, "Game frame rate");
                });
                ui.add_space(6.0);
                if elevated {
                    ui.label(
                        RichText::new("Event Tracing is available. Pick the game process and start the session.")
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                } else {
                    ui.label(
                        RichText::new(
                            "Windows only reports the frame rate of another application through Event Tracing, \
                             which needs administrator rights. Restart ToolJar as administrator to measure a game.",
                        )
                        .font(font(12.0, "medium"))
                        .color(p.warning),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Process").font(font(12.0, "medium")).color(p.muted));
                    let current = self
                        .target
                        .and_then(|pid| self.processes.iter().find(|(p, _, _, _)| *p == pid))
                        .map(|(pid, name, _, _)| format!("{name}  ({pid})"))
                        .unwrap_or_else(|| "All processes".to_string());
                    egui::ComboBox::from_id_salt("fps_target")
                        .selected_text(current)
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.target, None, "All processes");
                            for (pid, name, cpu, memory) in &self.processes {
                                let label = format!("{name}  ({pid})  {cpu:.0}%  {}", format_bytes(*memory));
                                ui.selectable_value(&mut self.target, Some(*pid), label);
                            }
                        });
                    if ui::secondary_button(ui, "Refresh").clicked() {
                        self.refresh_processes();
                    }
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if running {
                        if ui::danger_button(ui, "Stop measuring").clicked() {
                            fps::stop();
                            self.status = Some("Session stopped".to_string());
                        }
                    } else if ui::primary_button(ui, "Start measuring").clicked() {
                        fps::set_target(self.target);
                        match fps::start() {
                            Ok(()) => self.status = Some("Session started".to_string()),
                            Err(e) => self.status = Some(e),
                        }
                    }
                    if !elevated && ui::secondary_button(ui, "Restart as administrator").clicked() {
                        match crate::dns::spawn_elevated(&[]) {
                            Ok(()) => {
                                ctx.toasts.info("Starting an elevated copy");
                                ctx.nav.quit = true;
                            }
                            Err(e) => ctx.toasts.error(e),
                        }
                    }
                });
                if let Some(message) = &self.status {
                    ui.add_space(6.0);
                    ui.label(RichText::new(message).font(font(12.0, "medium")).color(p.muted));
                }
                if let Some(pid) = self.target {
                    if let Some((_, name, cpu, memory)) = self.processes.iter().find(|(p, _, _, _)| *p == pid) {
                        ui.add_space(8.0);
                        ui::kv_row(ui, "Process", name);
                        ui::kv_row(ui, "CPU", &format!("{cpu:.1}%"));
                        ui::kv_row(ui, "Memory", &format_bytes(*memory));
                        ui::kv_row(
                            ui,
                            "GPU engine load",
                            &self
                                .gpu_usage
                                .map(|u| format!("{u:.0}%"))
                                .unwrap_or_else(|| "not reported".to_string()),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui::secondary_button(ui, "High priority").clicked() {
                                match crate::gaming::set_priority(pid, "High") {
                                    Ok(()) => ctx.toasts.success("Priority raised"),
                                    Err(e) => ctx.toasts.error(e),
                                }
                            }
                            if ui::secondary_button(ui, "Normal priority").clicked() {
                                match crate::gaming::set_priority(pid, "Normal") {
                                    Ok(()) => ctx.toasts.success("Priority restored"),
                                    Err(e) => ctx.toasts.error(e),
                                }
                            }
                        });
                    }
                }
            });
            ui.add_space(12.0);

            // Overlay
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    icons::show(ui, "monitor", 16.0, p.accent);
                    ui.add_space(4.0);
                    ui::card_title(ui, "Always-on-top counter");
                });
                ui.add_space(6.0);
                ui::switch_row(
                    ui,
                    "Show the FPS counter",
                    "A small transparent window that stays above the game",
                    &mut ctx.config.fps.enabled,
                );
                ui::soft_separator(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(120.0, 24.0), egui::Label::new(RichText::new("Position").color(p.text)));
                    egui::ComboBox::from_id_salt("fps_corner")
                        .selected_text(ctx.config.fps.corner.name())
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for corner in OverlayCorner::ALL {
                                ui.selectable_value(&mut ctx.config.fps.corner, corner, corner.name());
                            }
                        });
                });
                ui::switch_row(ui, "Show frame time", "Add the milliseconds line", &mut ctx.config.fps.show_frame_time);
                ui::switch_row(ui, "Show the source", "Name the game the number comes from", &mut ctx.config.fps.show_target);
            });
            ui.add_space(12.0);

            // Graph
            ui::card(ui, |ui| {
                ui::card_title(ui, "Frame time");
                ui.label(
                    RichText::new("Lower is better. Spikes point at a busy main thread or a heavy background task.")
                        .font(font(12.0, "medium"))
                        .color(p.muted),
                );
                ui.add_space(8.0);
                if self.frame_times.len() > 1 {
                    ui::sparkline(ui, &self.frame_times, None, p.accent, 90.0);
                } else {
                    ui.label(RichText::new("Collecting samples...").font(font(12.0, "medium")).color(p.faint));
                }
            });
            ui.add_space(12.0);

            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    icons::show(ui, "info", 16.0, p.accent);
                    ui.add_space(4.0);
                    ui.label(RichText::new("Where the number comes from").font(font(13.0, "semibold")).color(p.text));
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "With an Event Tracing session ToolJar counts the Present calls of the selected process, \
                         which is exactly what a frame rate counter in a game overlay does. Without administrator \
                         rights the session cannot be created, so the tool falls back to the frame rate of the \
                         ToolJar window itself.",
                    )
                    .font(font(12.0, "medium"))
                    .color(p.muted),
                );
            });
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(FpsMonitor::default()));
}
