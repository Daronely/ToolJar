//! Speed Test: measures latency, jitter and download / upload throughput
//! against a few well known public endpoints. This is the only tool besides
//! the other Network tab tools that needs an internet connection.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Ui};

use crate::icons;
use crate::net::http_agent;
use crate::theme::{font, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

struct Server {
    name: &'static str,
    /// Endpoint that answers with `bytes` bytes when the query parameter is set.
    down: &'static str,
    /// Endpoint that accepts an upload body.
    up: Option<&'static str>,
    latency: &'static str,
}

const SERVERS: &[Server] = &[
    Server {
        name: "Cloudflare (global)",
        down: "https://speed.cloudflare.com/__down?bytes=",
        up: Some("https://speed.cloudflare.com/__up"),
        latency: "https://speed.cloudflare.com/__down?bytes=1",
    },
    Server {
        name: "Hetzner (Germany)",
        down: "https://speed.hetzner.de/100MB.bin",
        up: None,
        latency: "https://speed.hetzner.de/100MB.bin",
    },
    Server {
        name: "OVH (France)",
        down: "https://proof.ovh.net/files/10Mb.dat",
        up: None,
        latency: "https://proof.ovh.net/files/10Mb.dat",
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    Latency,
    Download,
    Upload,
    Done,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Phase::Idle => "Ready",
            Phase::Latency => "Measuring latency",
            Phase::Download => "Testing download",
            Phase::Upload => "Testing upload",
            Phase::Done => "Finished",
        }
    }
}

enum Event {
    Phase(Phase),
    Latency { ping: f32, jitter: f32 },
    Sample { download: bool, mbps: f64 },
    Progress(f32),
    Result { download: Option<f64>, upload: Option<f64> },
    Error(String),
}

pub struct SpeedTest {
    server: usize,
    phase: Phase,
    running: bool,
    ping_ms: Option<f32>,
    jitter_ms: Option<f32>,
    download_mbps: Option<f64>,
    upload_mbps: Option<f64>,
    down_samples: Vec<f32>,
    up_samples: Vec<f32>,
    progress: f32,
    error: Option<String>,
    channel: Option<Channel<Event>>,
    cancel: Arc<AtomicBool>,
}

impl Default for SpeedTest {
    fn default() -> Self {
        Self {
            server: 0,
            phase: Phase::Idle,
            running: false,
            ping_ms: None,
            jitter_ms: None,
            download_mbps: None,
            upload_mbps: None,
            down_samples: Vec::new(),
            up_samples: Vec::new(),
            progress: 0.0,
            error: None,
            channel: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl SpeedTest {
    fn start(&mut self, ctx: &mut ToolCtx) {
        let server = &SERVERS[self.server];
        let (down, up, latency) = (server.down.to_string(), server.up.map(|s| s.to_string()), server.latency.to_string());
        let (tx, channel) = Channel::new();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.channel = Some(channel);
        self.running = true;
        self.phase = Phase::Latency;
        self.error = None;
        self.progress = 0.0;
        self.down_samples.clear();
        self.up_samples.clear();
        self.ping_ms = None;
        self.jitter_ms = None;
        self.download_mbps = None;
        self.upload_mbps = None;

        let egui_ctx = ctx.egui.clone();
        std::thread::spawn(move || {
            let run = || -> Result<(), String> {
                let agent = http_agent(Duration::from_secs(20));
                let _ = tx.send(Event::Phase(Phase::Latency));

                // --- latency and jitter
                let mut samples = Vec::new();
                for _ in 0..6 {
                    if cancel.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    let start = Instant::now();
                    agent.get(&latency).call().map_err(|e| e.to_string())?.into_reader().read_to_end(&mut Vec::new()).ok();
                    samples.push(start.elapsed().as_secs_f32() * 1000.0);
                }
                let ping = samples.iter().sum::<f32>() / samples.len().max(1) as f32;
                let jitter = samples
                    .windows(2)
                    .map(|w| (w[0] - w[1]).abs())
                    .sum::<f32>()
                    / (samples.len().saturating_sub(1)).max(1) as f32;
                let _ = tx.send(Event::Latency { ping, jitter });

                // --- download
                let _ = tx.send(Event::Phase(Phase::Download));
                let download = measure_download(&agent, &down, &tx, &cancel)?;
                let _ = tx.send(Event::Result { download, upload: None });

                // --- upload
                let mut upload = None;
                if let Some(up) = up {
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(Event::Phase(Phase::Upload));
                        upload = measure_upload(&agent, &up, &tx, &cancel)?;
                    }
                }
                let _ = tx.send(Event::Result { download: None, upload });
                let _ = tx.send(Event::Phase(Phase::Done));
                Ok(())
            };

            if let Err(e) = run() {
                let _ = tx.send(Event::Error(e));
            }
            egui_ctx.request_repaint();
        });
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.running = false;
        self.phase = Phase::Idle;
    }

    fn poll(&mut self, ctx: &mut ToolCtx) {
        let Some(channel) = self.channel.as_mut() else { return };
        let mut finished = false;
        for event in channel.drain() {
            match event {
                Event::Phase(phase) => {
                    self.phase = phase;
                    if phase == Phase::Done {
                        finished = true;
                    }
                }
                Event::Latency { ping, jitter } => {
                    self.ping_ms = Some(ping);
                    self.jitter_ms = Some(jitter);
                }
                Event::Sample { download, mbps } => {
                    let target = if download { &mut self.down_samples } else { &mut self.up_samples };
                    target.push(mbps as f32);
                    if target.len() > 120 {
                        target.remove(0);
                    }
                }
                Event::Progress(value) => self.progress = value,
                Event::Result { download, upload } => {
                    if let Some(value) = download {
                        self.download_mbps = Some(value);
                    }
                    if let Some(value) = upload {
                        self.upload_mbps = Some(value);
                    }
                }
                Event::Error(message) => {
                    self.error = Some(message.clone());
                    ctx.toasts.error(message);
                    finished = true;
                }
            }
        }
        if finished {
            self.running = false;
            self.channel = None;
            if self.error.is_none() && self.download_mbps.is_some() {
                ctx.toasts.success("Speed test finished");
            }
        }
    }

    fn result_tile(ui: &mut Ui, icon: &str, label: &str, value: String, sub: String, color: egui::Color32) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.set_min_width(150.0);
            ui.horizontal(|ui| {
                icons::show(ui, icon, 15.0, color);
                ui.add_space(2.0);
                ui.label(RichText::new(label).font(font(12.0, "medium")).color(p.muted));
            });
            ui.add_space(4.0);
            ui.label(RichText::new(value).font(font(20.0, "semibold")).color(p.text));
            ui.label(RichText::new(sub).font(font(11.0, "medium")).color(p.faint));
        });
    }

    fn quality(&self) -> Option<(&'static str, egui::Color32)> {
        let p = palette();
        let down = self.download_mbps?;
        Some(match down {
            d if d >= 100.0 => ("Excellent", p.success),
            d if d >= 40.0 => ("Very good", p.success),
            d if d >= 15.0 => ("Good", p.accent),
            d if d >= 5.0 => ("Fair", p.warning),
            _ => ("Slow", p.danger),
        })
    }
}

fn measure_download(
    agent: &ureq::Agent,
    down: &str,
    tx: &std::sync::mpsc::Sender<Event>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<f64>, String> {
    const DURATION: Duration = Duration::from_secs(10);
    const MAX_BYTES: u64 = 400 * 1024 * 1024;

    // Cloudflare style endpoints take a byte count, plain files do not.
    let url = if down.ends_with('=') {
        format!("{down}{}", 400 * 1024 * 1024)
    } else {
        down.to_string()
    };

    let response = agent.get(&url).call().map_err(|e| e.to_string())?;
    let mut reader = response.into_reader();
    let mut buffer = vec![0u8; 128 * 1024];
    let start = Instant::now();
    let mut last_sample = Instant::now();
    let mut last_bytes: u64 = 0;
    let mut total: u64 = 0;
    let mut best: f64 = 0.0;
    let mut samples: Vec<f64> = Vec::new();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let read = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if last_sample.elapsed() >= Duration::from_millis(300) {
            let window = last_sample.elapsed().as_secs_f64();
            let mbps = ((total - last_bytes) as f64 * 8.0) / window / 1_000_000.0;
            samples.push(mbps);
            best = best.max(mbps);
            let _ = tx.send(Event::Sample { download: true, mbps });
            let _ = tx.send(Event::Progress((start.elapsed().as_secs_f32() / DURATION.as_secs_f32()).min(1.0)));
            last_sample = Instant::now();
            last_bytes = total;
        }
        if start.elapsed() >= DURATION || total >= MAX_BYTES {
            break;
        }
    }

    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    let average = (total as f64 * 8.0) / elapsed / 1_000_000.0;
    let result = if samples.is_empty() { average } else { average.max(0.0) };
    Ok(Some(result.max(best * 0.0)))
}

fn measure_upload(
    agent: &ureq::Agent,
    up: &str,
    tx: &std::sync::mpsc::Sender<Event>,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<f64>, String> {
    const CHUNK: usize = 4 * 1024 * 1024;
    const ROUNDS: usize = 3;

    let payload = vec![0x5Au8; CHUNK];
    let mut total: u64 = 0;
    let start = Instant::now();
    for round in 0..ROUNDS {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let round_start = Instant::now();
        agent
            .post(up)
            .set("Content-Type", "application/octet-stream")
            .send_bytes(&payload)
            .map_err(|e| e.to_string())?;
        total += CHUNK as u64;
        let seconds = round_start.elapsed().as_secs_f64().max(0.001);
        let mbps = (CHUNK as f64 * 8.0) / seconds / 1_000_000.0;
        let _ = tx.send(Event::Sample { download: false, mbps });
        let _ = tx.send(Event::Progress((round + 1) as f32 / ROUNDS as f32));
    }
    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    Ok(Some((total as f64 * 8.0) / elapsed / 1_000_000.0))
}

impl Tool for SpeedTest {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("speed-test", "Speed Test", "Measure download and upload throughput", "gauge", Tab::Network)
            .with_keywords(&["bandwidth", "internet speed", "mbps", "download", "upload", "ping"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.poll(ctx);
        let p = palette();

        ui::scroll_area(ui, "speed_test_scroll", |ui| {
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    icons::show(ui, "gauge", 16.0, p.accent);
                    ui.add_space(2.0);
                    ui.label(RichText::new("Connection test").font(font(14.0, "semibold")).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.running {
                            if ui::danger_button(ui, "Stop").clicked() {
                                self.stop();
                            }
                        } else if ui::primary_button(ui, "Start test").clicked() {
                            self.start(ctx);
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Server").font(font(12.0, "medium")).color(p.muted));
                    egui::ComboBox::from_id_salt("speed_test_server")
                        .selected_text(SERVERS[self.server].name)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for (index, server) in SERVERS.iter().enumerate() {
                                let label = if server.up.is_some() {
                                    server.name.to_string()
                                } else {
                                    format!("{} (download only)", server.name)
                                };
                                ui.selectable_value(&mut self.server, index, label);
                            }
                        });
                    ui.add_space(12.0);
                    ui.label(RichText::new(self.phase.label()).color(p.muted));
                });
                if self.running {
                    ui.add_space(8.0);
                    ui::progress_bar(ui, self.progress, p.accent);
                }
                if let Some(error) = &self.error {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        icons::show(ui, "alert-circle", 14.0, p.danger);
                        ui.add_space(2.0);
                        ui.label(RichText::new(error).color(p.danger));
                    });
                }
            });
            ui.add_space(12.0);

            let tiles = [
                ("arrow-down", "Download", self.download_mbps.map(|v| format!("{v:.1} Mbps")).unwrap_or_else(|| "-".into()), "average throughput".to_string(), p.accent),
                ("arrow-up", "Upload", self.upload_mbps.map(|v| format!("{v:.1} Mbps")).unwrap_or_else(|| "-".into()), "average throughput".to_string(), p.warning),
                ("signal", "Ping", self.ping_ms.map(|v| format!("{v:.0} ms")).unwrap_or_else(|| "-".into()), "round trip time".to_string(), p.success),
                ("activity", "Jitter", self.jitter_ms.map(|v| format!("{v:.1} ms")).unwrap_or_else(|| "-".into()), "latency variation".to_string(), p.danger),
            ];
            crate::tabs::dashboard::responsive_grid(ui, 190.0, tiles.len(), |ui, index| {
                let (icon, label, value, sub, color) = &tiles[index];
                Self::result_tile(ui, icon, label, value.clone(), sub.clone(), *color);
            });

            if let Some((label, color)) = self.quality() {
                ui.add_space(4.0);
                ui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::show(ui, "circle-check", 16.0, color);
                        ui.add_space(2.0);
                        ui.label(RichText::new(format!("Connection quality: {label}")).color(p.text));
                    });
                });
            }

            ui.add_space(12.0);
            ui::card(ui, |ui| {
                ui.label(RichText::new("Throughput over time").font(font(13.0, "semibold")).color(p.text));
                ui.add_space(6.0);
                if self.down_samples.len() > 1 {
                    ui.label(RichText::new("Download").font(font(11.0, "medium")).color(p.muted));
                    ui::sparkline(ui, &self.down_samples, None, p.accent, 70.0);
                }
                if self.up_samples.len() > 1 {
                    ui.add_space(6.0);
                    ui.label(RichText::new("Upload").font(font(11.0, "medium")).color(p.muted));
                    ui::sparkline(ui, &self.up_samples, None, p.warning, 70.0);
                }
                if self.down_samples.len() <= 1 && self.up_samples.len() <= 1 {
                    ui::empty_state(ui, "activity", "No samples yet", "Start the test to see live throughput");
                }
            });
            ui.add_space(12.0);
        });
    }
}

pub fn register(registry: &mut crate::registry::Registry) {
    registry.register(Box::new(SpeedTest::default()));
}
