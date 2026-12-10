//! Network Monitor for gaming: continuous latency, jitter and packet loss
//! against a game server or any host.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use egui::{RichText, Sense, Ui, Vec2};

use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const HISTORY: usize = 120;

pub struct GamingNetwork {
    host: String,
    port: u16,
    running: bool,
    resolved: Option<Ipv4Addr>,
    job: Job<(Option<f32>, bool)>,
    samples: Vec<Option<f32>>,
    last_probe: Option<Instant>,
    interval_ms: u64,
}

impl Default for GamingNetwork {
    fn default() -> Self {
        Self {
            host: "1.1.1.1".to_string(),
            port: 443,
            running: false,
            resolved: None,
            job: Job::default(),
            samples: Vec::new(),
            last_probe: None,
            interval_ms: 1000,
        }
    }
}

impl GamingNetwork {
    fn stats(&self) -> (f32, f32, f32, u32, u32) {
        let mut total = 0.0;
        let mut count = 0;
        let mut lost = 0;
        for sample in &self.samples {
            match sample {
                Some(ms) => {
                    total += ms;
                    count += 1;
                }
                None => lost += 1,
            }
        }
        let avg = if count > 0 { total / count as f32 } else { 0.0 };
        // Jitter is the mean difference between consecutive replies.
        let mut jitter_sum = 0.0;
        let mut jitter_count = 0;
        let mut previous: Option<f32> = None;
        for sample in &self.samples {
            if let (Some(current), Some(last)) = (*sample, previous) {
                jitter_sum += (current - last).abs();
                jitter_count += 1;
            }
            previous = *sample;
        }
        let jitter = if jitter_count > 0 { jitter_sum / jitter_count as f32 } else { 0.0 };
        (avg, jitter, 0.0, count, lost)
    }
}

impl Tool for GamingNetwork {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "gaming-network",
            "Network Monitor",
            "Ping, jitter and packet loss for a game server",
            "signal",
            Tab::Gaming,
        )
        .with_keywords(&["ping", "latency", "jitter", "packet loss", "lag", "network"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();

        if let Some((sample, _ok)) = self.job.poll() {
            self.samples.push(sample);
            if self.samples.len() > HISTORY {
                self.samples.remove(0);
            }
        }
        if self.running && self.last_probe.map(|t| t.elapsed().as_millis() as u64 >= self.interval_ms).unwrap_or(true)
        {
            self.last_probe = Some(Instant::now());
            let host = self.host.trim().to_string();
            let port = self.port;
            let egui_ctx = ctx.egui.clone();
            self.job = Job::spawn(&egui_ctx, move || {
                let ip = crate::icmp::resolve_v4(&host).ok();
                let sample = ip.and_then(|ip| {
                    if let Ok(reply) = crate::icmp::ping(ip, 64, 900) {
                        if reply.success() {
                            return Some(reply.rtt_ms as f32);
                        }
                    }
                    crate::net::tcp_latency(std::net::IpAddr::V4(ip), port, Duration::from_millis(900))
                });
                (sample, sample.is_some())
            });
        }

        let (avg, jitter, _, replies, lost) = self.stats();
        let total = replies + lost;
        let loss = if total > 0 { lost as f32 / total as f32 * 100.0 } else { 0.0 };

        ui::scroll_area(ui, "gaming_network_scroll", |ui| {
            ui::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Host").font(font(12.0, "medium")).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.host).desired_width(180.0));
                    ui.add_space(6.0);
                    ui.label(RichText::new("TCP port").font(font(12.0, "medium")).color(p.muted));
                    let mut port = self.port.to_string();
                    if ui.add(egui::TextEdit::singleline(&mut port).desired_width(60.0)).changed() {
                        if let Ok(value) = port.trim().parse::<u16>() {
                            self.port = value;
                        }
                    }
                    ui.add_space(6.0);
                    if ui::primary_button(ui, if self.running { "Stop" } else { "Start" }).clicked() {
                        self.running = !self.running;
                        if !self.running {
                            self.samples.clear();
                            self.resolved = None;
                        }
                    }
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.samples.clear();
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new("ICMP is used first; when a server blocks it the TCP handshake time is shown instead.")
                        .font(font(11.0, "medium"))
                        .color(p.faint),
                );
            });
            ui.add_space(12.0);

            let tiles = [
                ("signal", "Average latency", format!("{avg:.0} ms"), p.accent),
                ("activity", "Jitter", format!("{jitter:.1} ms"), p.warning),
                ("trending-down", "Packet loss", format!("{loss:.0}%"), if loss > 0.0 { p.danger } else { p.success }),
                ("timer", "Samples", format!("{total}"), p.muted),
            ];
            crate::tabs::dashboard::responsive_grid(ui, 200.0, tiles.len(), |ui, index| {
                let (icon, label, value, color) = &tiles[index];
                ui::card(ui, |ui| {
                    ui.set_min_width(160.0);
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                        ui.painter().rect_filled(rect, crate::theme::rounding(8), crate::theme::mix(p.card, *color, 0.18));
                        icons::paint_at(ui, rect.shrink(5.0), icon, *color);
                        ui.add_space(2.0);
                        ui.label(RichText::new(*label).font(font(12.0, "medium")).color(p.muted));
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(value).font(font(20.0, "semibold")).color(p.text));
                });
            });
            ui.add_space(12.0);

            ui::card(ui, |ui| {
                ui::card_title(ui, "Latency over time");
                ui.add_space(6.0);
                let values: Vec<f32> = self.samples.iter().map(|s| s.unwrap_or(0.0)).collect();
                if values.len() > 1 {
                    ui::sparkline(ui, &values, None, p.accent, 110.0);
                } else {
                    ui.label(RichText::new("Press Start to collect samples.").font(font(12.0, "medium")).color(p.faint));
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{} replies, {} lost", replies, lost)).font(font(11.0, "medium")).color(p.faint),
                );
            });
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GamingNetwork::default()));
}
