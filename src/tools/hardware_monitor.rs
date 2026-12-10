//! Hardware Monitor: live CPU, GPU, memory and temperature readouts with
//! history graphs.

use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::gaming::{self, GpuInfo};
use crate::icons;
use crate::registry::Registry;
use crate::stats::HISTORY_LEN;
use crate::tabs::dashboard::responsive_grid;
use crate::theme::{font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{format_bytes, format_rate};

#[derive(Default)]
pub struct HardwareMonitor {
    gpu_job: Job<Vec<GpuInfo>>,
    gpu: Vec<GpuInfo>,
    gpu_at: Option<Instant>,
    gpu_error: Option<String>,
}

impl HardwareMonitor {
    fn refresh_gpu(&mut self, ctx: &egui::Context) {
        if self.gpu_job.is_running() {
            return;
        }
        let egui_ctx = ctx.clone();
        self.gpu_job = Job::spawn(&egui_ctx, gaming::gpu_info);
    }

    fn tile(ui: &mut Ui, icon: &str, label: &str, value: &str, sub: &str, color: egui::Color32, spark: Option<&[f32]>, max: Option<f32>) {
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
            ui.add_space(6.0);
            match spark {
                Some(values) if values.len() > 1 => {
                    ui::sparkline(ui, values, max, color, 30.0);
                }
                _ => {
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::hover());
                }
            }
        });
    }
}

impl Tool for HardwareMonitor {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "hardware-monitor",
            "Hardware Monitor",
            "Live CPU, GPU, memory and temperature graphs",
            "cpu",
            Tab::Gaming,
        )
        .with_keywords(&["temperature", "gpu", "cpu", "ram", "sensors", "monitor"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let snap = ctx.stats.snapshot();

        if self.gpu_at.map(|t| t.elapsed() > Duration::from_secs(2)).unwrap_or(true) {
            self.gpu_at = Some(Instant::now());
            self.refresh_gpu(ctx.egui);
        }
        if let Some(gpus) = self.gpu_job.poll() {
            self.gpu = gpus;
            self.gpu_error = None;
        }
        let gpu = self.gpu.first().cloned().unwrap_or_default();

        ui::scroll_area(ui, "hardware_monitor_scroll", |ui| {
            // Live tiles
            let temp = snap.cpu_temp;
            let tiles: Vec<(&str, &str, String, String, egui::Color32, Option<Vec<f32>>, Option<f32>)> = vec![
                (
                    "cpu",
                    "CPU",
                    format!("{:.0}%", snap.cpu_usage),
                    format!("{} logical cores", snap.cpu_cores.len()),
                    p.accent,
                    Some(snap.cpu_history.clone()),
                    Some(100.0),
                ),
                (
                    "memory-stick",
                    "Memory",
                    format!("{:.0}%", snap.mem_percent()),
                    format!("{} of {}", format_bytes(snap.mem_used), format_bytes(snap.mem_total)),
                    p.success,
                    None,
                    None,
                ),
                (
                    "microchip",
                    "GPU",
                    match gpu.usage {
                        Some(usage) => format!("{usage:.0}%"),
                        None => "-".to_string(),
                    },
                    if gpu.name.is_empty() { "no adapter reported".to_string() } else { crate::util::truncate_middle(&gpu.name, 28) },
                    p.warning,
                    None,
                    None,
                ),
                (
                    "thermometer",
                    "CPU temp",
                    temp.map(|t| format!("{t:.0} °C")).unwrap_or_else(|| "n/a".to_string()),
                    if temp.is_some() {
                        if snap.temp_source.is_empty() { "sensor reading".to_string() } else { snap.temp_source.clone() }
                    } else {
                        "no sensor exposed".to_string()
                    },
                    p.danger,
                    None,
                    None,
                ),
                (
                    "arrow-down",
                    "Download",
                    format_rate(snap.rx_rate),
                    format!("total {}", format_bytes(snap.nets.iter().map(|n| n.total_rx).sum())),
                    p.accent,
                    Some(snap.rx_history.clone()),
                    None,
                ),
                (
                    "arrow-up",
                    "Upload",
                    format_rate(snap.tx_rate),
                    format!("total {}", format_bytes(snap.nets.iter().map(|n| n.total_tx).sum())),
                    p.warning,
                    Some(snap.tx_history.clone()),
                    None,
                ),
            ];

            responsive_grid(ui, 210.0, tiles.len(), |ui, index| {
                let (icon, label, value, sub, color, spark, max) = &tiles[index];
                Self::tile(ui, icon, label, value, sub, *color, spark.as_deref(), *max);
            });
            ui.add_space(12.0);

            // Per core load
            ui::card(ui, |ui| {
                ui::card_title(ui, "CPU cores");
                ui.add_space(6.0);
                let cores = snap.cpu_cores.clone();
                responsive_grid(ui, 150.0, cores.len().max(1), |ui, index| {
                    let usage = cores.get(index).copied().unwrap_or(0.0);
                    ui.horizontal(|ui| {
                        ui.add_sized(Vec2::new(54.0, 18.0), egui::Label::new(RichText::new(format!("Core {index}")).font(font(11.0, "medium")).color(p.muted)));
                        ui.add_space(4.0);
                        let color = if usage > 85.0 { p.danger } else if usage > 60.0 { p.warning } else { p.accent };
                        let bar_width = (ui.available_width() - 50.0).max(30.0);
                        ui::progress_bar_width(ui, usage / 100.0, color, bar_width);
                        ui.add_sized(Vec2::new(40.0, 18.0), egui::Label::new(RichText::new(format!("{usage:.0}%")).font(font(11.0, "semibold")).color(p.text)));
                    });
                });
            });
            ui.add_space(12.0);

            // GPU and sensors
            let wide = ui.available_width() > 760.0;
            if wide {
                ui::split_columns(ui, 2, |column, index| {
                    if index == 0 {
                        Self::gpu_card(column, &self.gpu, &self.gpu_error);
                    } else {
                        Self::sensor_card(column, ctx);
                    }
                });
            } else {
                Self::gpu_card(ui, &self.gpu, &self.gpu_error);
                ui.add_space(12.0);
                Self::sensor_card(ui, ctx);
            }
            ui.add_space(12.0);

            // Network adapters
            if !snap.nets.is_empty() {
                ui.add_space(12.0);
                ui::card(ui, |ui| {
                    ui::card_title(ui, "Network adapters");
                    ui.add_space(6.0);
                    for net in &snap.nets {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                Vec2::new(180.0, 18.0),
                                egui::Label::new(
                                    RichText::new(crate::util::truncate_middle(&net.name, 26))
                                        .font(font(12.0, "medium"))
                                        .color(p.text),
                                ),
                            );
                            ui.add_sized(
                                Vec2::new(100.0, 18.0),
                                egui::Label::new(
                                    RichText::new(format_rate(net.rx_rate)).font(font(12.0, "medium")).color(p.muted),
                                ),
                            );
                            ui.add_sized(
                                Vec2::new(100.0, 18.0),
                                egui::Label::new(
                                    RichText::new(format_rate(net.tx_rate)).font(font(12.0, "medium")).color(p.muted),
                                ),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "total {} / {}",
                                        format_bytes(net.total_rx),
                                        format_bytes(net.total_tx)
                                    ))
                                    .font(font(11.0, "medium"))
                                    .color(p.faint),
                                );
                            });
                        });
                    }
                });
            }

            // CPU history
            ui::card(ui, |ui| {
                ui::card_title(ui, "CPU load history");
                ui.label(
                    RichText::new(format!("last {} seconds", HISTORY_LEN)).font(font(11.0, "medium")).color(p.faint),
                );
                ui.add_space(6.0);
                ui::sparkline(ui, &snap.cpu_history, Some(100.0), p.accent, 80.0);
            });
        });
    }
}

impl HardwareMonitor {
    fn gpu_card(ui: &mut Ui, gpus: &[GpuInfo], error: &Option<String>) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Graphics adapters");
            ui.add_space(6.0);
            if let Some(message) = error {
                ui.label(RichText::new(message).font(font(12.0, "medium")).color(p.danger));
            }
            if gpus.is_empty() {
                ui.label(RichText::new("Windows did not report an adapter.").font(font(12.0, "medium")).color(p.muted));
                return;
            }
            for gpu in gpus {
                ui.label(RichText::new(&gpu.name).font(font(13.0, "semibold")).color(p.text));
                ui::kv_row(ui, "Driver", &crate::util::truncate_middle(&gpu.driver, 26));
                ui::kv_row(
                    ui,
                    "Memory",
                    &if gpu.memory_mb > 0 { format!("{} MB", gpu.memory_mb) } else { "not reported".to_string() },
                );
                if let Some(usage) = gpu.usage {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Engine load").font(font(11.0, "medium")).color(p.faint));
                    ui::progress_bar(ui, usage / 100.0, p.warning);
                }
                ui.add_space(8.0);
            }
        });
    }

    fn sensor_card(ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let snap = ctx.stats.snapshot();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Sensors");
            ui.add_space(6.0);
            ui::kv_row(
                ui,
                "CPU package",
                &snap.cpu_temp.map(|t| format!("{t:.1} °C")).unwrap_or_else(|| "not exposed".to_string()),
            );
            if !snap.temp_source.is_empty() {
                ui::kv_row(ui, "Sensor", &snap.temp_source);
            }
            if snap.temps.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("No extra temperature sensor answered.")
                        .font(font(12.0, "medium"))
                        .color(p.muted),
                );
            } else {
                for (label, value) in &snap.temps {
                    ui::kv_row(ui, &crate::util::truncate_middle(label, 26), &format!("{value:.1} °C"));
                }
            }
            ui.add_space(6.0);
            ui::kv_row(ui, "Processor", &crate::util::truncate_middle(&snap.cpu_brand, 30));
            ui::kv_row(ui, "Swap", &format!("{} / {}", format_bytes(snap.swap_used), format_bytes(snap.swap_total)));
            ui::kv_row(ui, "Processes", &snap.process_count.to_string());
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(HardwareMonitor::default()));
}
