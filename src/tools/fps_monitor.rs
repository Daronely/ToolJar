//! FPS Monitor: frame rate and frame time of the ToolJar render loop, the
//! display refresh rate and the load of a selected game process.
//!
//! Windows only reports the frame rate of another application through Event
//! Tracing, which needs administrator rights. ToolJar therefore measures its
//! own render loop and the selected process load, and says so plainly instead
//! of showing a made up number.

use std::time::Instant;

use egui::{RichText, Sense, Ui, Vec2};

use crate::gaming;
use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{format_bytes, truncate_middle};

const SAMPLES: usize = 120;

pub struct FpsMonitor {
    last_frame: Option<Instant>,
    frame_times: Vec<f32>,
    target: Option<String>,
    processes: Vec<(u32, String, f32, u64)>,
    refresh_at: Option<Instant>,
    refresh_rate: Option<u32>,
    gpu_usage: Option<f32>,
}

impl Default for FpsMonitor {
    fn default() -> Self {
        Self {
            last_frame: None,
            frame_times: Vec::new(),
            target: None,
            processes: Vec::new(),
            refresh_at: None,
            refresh_rate: display_refresh_rate(),
            gpu_usage: None,
        }
    }
}

#[cfg(windows)]
fn display_refresh_rate() -> Option<u32> {
    use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, ReleaseDC, VREFRESH};
    use windows::Win32::Foundation::HWND;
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
    fn record_frame(&mut self) {
        let now = Instant::now();
        if let Some(previous) = self.last_frame {
            let ms = now.duration_since(previous).as_secs_f32() * 1000.0;
            self.frame_times.push(ms);
            if self.frame_times.len() > SAMPLES {
                self.frame_times.remove(0);
            }
        }
        self.last_frame = Some(now);
    }

    fn average_ms(&self) -> f32 {
        if self.frame_times.is_empty() {
            return 0.0;
        }
        self.frame_times.iter().sum::<f32>() / self.frame_times.len() as f32
    }

    fn worst_ms(&self) -> f32 {
        self.frame_times.iter().copied().fold(0.0, f32::max)
    }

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
        self.gpu_usage = gaming::gpu_info().first().and_then(|g| g.usage);
    }
}

impl Tool for FpsMonitor {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "fps-monitor",
            "FPS Monitor",
            "Frame rate, frame time and game process load",
            "gauge",
            Tab::Gaming,
        )
        .with_keywords(&["fps", "frame", "frametime", "overlay", "performance"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        self.record_frame();
        if self.refresh_at.map(|t| t.elapsed().as_secs() > 2).unwrap_or(true) {
            self.refresh_at = Some(Instant::now());
            self.refresh_processes();
        }

        let average = self.average_ms();
        let fps = if average > 0.0 { 1000.0 / average } else { 0.0 };
        let worst = self.worst_ms();

        ui::scroll_area(ui, "fps_monitor_scroll", |ui| {
            let tiles: Vec<(&str, &str, String, String, egui::Color32)> = vec![
                ("gauge", "Frames per second", format!("{fps:.0}"), "ToolJar render loop".to_string(), p.accent),
                ("timer", "Average frame time", format!("{average:.2} ms"), format!("{SAMPLES} frame window"), p.success),
                ("trending-up", "Worst frame time", format!("{worst:.2} ms"), "highest in the window".to_string(), p.warning),
                (
                    "monitor",
                    "Display refresh",
                    self.refresh_rate.map(|r| format!("{r} Hz")).unwrap_or_else(|| "unknown".to_string()),
                    "reported by the driver".to_string(),
                    p.muted,
                ),
            ];
            crate::tabs::dashboard::responsive_grid(ui, 200.0, tiles.len(), |ui, index| {
                let (icon, label, value, sub, color) = &tiles[index];
                ui::card(ui, |ui| {
                    ui.set_min_width(170.0);
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                        ui.painter().rect_filled(rect, crate::theme::rounding(8), crate::theme::mix(p.card, *color, 0.18));
                        icons::paint_at(ui, rect.shrink(6.0), icon, *color);
                        ui.add_space(2.0);
                        ui.label(RichText::new(*label).font(font(12.0, "medium")).color(p.muted));
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(value).font(font(20.0, "semibold")).color(p.text));
                    ui.label(RichText::new(sub).font(font(11.0, "medium")).color(p.faint));
                });
            });
            ui.add_space(12.0);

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
                ui::card_title(ui, "Game process");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Watch").font(font(12.0, "medium")).color(p.muted));
                    let current = self.target.clone().unwrap_or_else(|| "Select a process".to_string());
                    egui::ComboBox::from_id_salt("fps_target")
                        .selected_text(truncate_middle(&current, 34))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for (pid, name, cpu, memory) in &self.processes {
                                let label = format!("{name}  ({pid})  {cpu:.0}%  {}", format_bytes(*memory));
                                ui.selectable_value(&mut self.target, Some(name.clone()), label);
                            }
                        });
                    if ui::secondary_button(ui, "Refresh").clicked() {
                        self.refresh_processes();
                    }
                });
                ui.add_space(8.0);

                if let Some(target) = self.target.clone() {
                    let entry = self.processes.iter().find(|(_, name, _, _)| name == &target).cloned();
                    match entry {
                        Some((pid, name, cpu, memory)) => {
                            ui::kv_row(ui, "Process", &name);
                            ui::kv_row(ui, "PID", &pid.to_string());
                            ui::kv_row(ui, "CPU", &format!("{cpu:.1}%"));
                            ui::kv_row(ui, "Memory", &format_bytes(memory));
                            ui::kv_row(
                                ui,
                                "GPU engine load",
                                &self
                                    .gpu_usage
                                    .map(|u| format!("{u:.0}%"))
                                    .unwrap_or_else(|| "not reported".to_string()),
                            );
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui::secondary_button(ui, "High priority").clicked() {
                                    match gaming::set_priority(pid, "High") {
                                        Ok(()) => ctx.toasts.success("Priority raised"),
                                        Err(e) => ctx.toasts.error(e),
                                    }
                                }
                                if ui::secondary_button(ui, "Normal priority").clicked() {
                                    match gaming::set_priority(pid, "Normal") {
                                        Ok(()) => ctx.toasts.success("Priority restored"),
                                        Err(e) => ctx.toasts.error(e),
                                    }
                                }
                            });
                        }
                        None => {
                            ui.label(
                                RichText::new("That process is no longer running.")
                                    .font(font(12.0, "medium"))
                                    .color(p.muted),
                            );
                        }
                    }
                } else {
                    ui::empty_state(ui, "gauge", "No process selected", "Pick a game from the list above");
                }
            });
            ui.add_space(12.0);

            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    icons::show(ui, "info", 16.0, p.accent);
                    ui.add_space(4.0);
                    ui.label(RichText::new("About game frame rates").font(font(13.0, "semibold")).color(p.text));
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Windows does not expose the frame rate of another application to a normal user. \
                         Reading it requires an Event Tracing session, which needs administrator rights. \
                         ToolJar therefore reports its own render loop, the display refresh rate and the load \
                         of the selected process. Use the Benchmark tool for a controlled frame time test.",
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
