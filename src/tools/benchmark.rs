//! Benchmark: measures CPU, memory and disk throughput so a machine can be
//! compared before and after tuning.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{RichText, Sense, Ui, Vec2};

use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

#[derive(Clone, Debug, Default)]
pub struct BenchResult {
    pub name: String,
    pub value: String,
    pub detail: String,
    pub score: f32,
    pub unit: String,
}

pub struct Benchmark {
    job: Job<Vec<BenchResult>>,
    results: Vec<BenchResult>,
    progress: Arc<AtomicUsize>,
    error: Option<String>,
}

impl Default for Benchmark {
    fn default() -> Self {
        Self {
            job: Job::default(),
            results: Vec::new(),
            progress: Arc::new(AtomicUsize::new(0)),
            error: None,
        }
    }
}

/// Count primes below `limit`; the inner loop is the workload.
fn sieve(limit: usize) -> usize {
    let mut flags = vec![true; limit + 1];
    let mut count = 0;
    let mut i = 2;
    while i * i <= limit {
        if flags[i] {
            let mut j = i * i;
            while j <= limit {
                flags[j] = false;
                j += i;
            }
        }
        i += 1;
    }
    for flag in flags.iter().skip(2) {
        if *flag {
            count += 1;
        }
    }
    count
}

fn cpu_score(threads: usize, duration: Duration) -> (f64, usize) {
    let started = Instant::now();
    let mut rounds = 0usize;
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            std::thread::spawn(move || {
                let mut local = 0usize;
                let begin = Instant::now();
                while begin.elapsed() < duration {
                    sieve(60_000);
                    local += 1;
                }
                local
            })
        })
        .collect();
    for handle in handles {
        rounds += handle.join().unwrap_or(0);
    }
    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    (rounds as f64 / elapsed, rounds)
}

fn memory_speed() -> f64 {
    let size = 64 * 1024 * 1024usize;
    let mut buffer = vec![0u8; size];
    let started = Instant::now();
    for (index, byte) in buffer.iter_mut().enumerate() {
        *byte = (index % 251) as u8;
    }
    let mut sum = 0u64;
    for byte in buffer.iter() {
        sum = sum.wrapping_add(*byte as u64);
    }
    std::hint::black_box(sum);
    let elapsed = started.elapsed().as_secs_f64().max(0.000_001);
    (size as f64 * 2.0) / elapsed / (1024.0 * 1024.0)
}

fn disk_speed() -> Result<(f64, f64), String> {
    let path = std::env::temp_dir().join(format!("tooljar-bench-{}.bin", std::process::id()));
    let size = 32 * 1024 * 1024usize;
    let data = vec![0x5Au8; size];

    let write_started = Instant::now();
    std::fs::write(&path, &data).map_err(|e| format!("cannot write the test file: {e}"))?;
    let write = size as f64 / write_started.elapsed().as_secs_f64().max(0.000_001) / (1024.0 * 1024.0);

    let read_started = Instant::now();
    let read_back = std::fs::read(&path).map_err(|e| format!("cannot read the test file: {e}"))?;
    let read = read_back.len() as f64 / read_started.elapsed().as_secs_f64().max(0.000_001) / (1024.0 * 1024.0);
    let _ = std::fs::remove_file(&path);
    Ok((write, read))
}

impl Tool for Benchmark {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "benchmark",
            "Benchmark",
            "Measure CPU, memory and disk performance",
            "trophy",
            Tab::Gaming,
        )
        .with_keywords(&["benchmark", "score", "speed", "test", "performance", "cpu"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        if let Some(results) = self.job.poll() {
            self.results = results;
            self.progress.store(0, Ordering::Relaxed);
        }

        ui::scroll_area(ui, "benchmark_scroll", |ui| {
            ui::card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui::card_title(ui, "System benchmark");
                        ui.label(
                            RichText::new("Runs a short CPU workload on every core, a memory pass and a disk write and read.")
                                .font(font(12.0, "medium"))
                                .color(p.muted),
                        );
                    });
                    let running = self.job.is_running();
                    if ui::primary_button(ui, if running { "Running..." } else { "Run benchmark" }).clicked() && !running {
                        self.error = None;
                        let progress = self.progress.clone();
                        let egui_ctx = ctx.egui.clone();
                        self.progress.store(0, Ordering::Relaxed);
                        self.job = Job::spawn(&egui_ctx, move || {
                            let mut out = Vec::new();
                            let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);

                            progress.store(1, Ordering::Relaxed);
                            let (single, _) = cpu_score(1, Duration::from_millis(1200));
                            out.push(BenchResult {
                                name: "CPU single thread".to_string(),
                                value: format!("{single:.0} rounds/s"),
                                detail: "prime sieve workload".to_string(),
                                score: (single / 60.0) as f32,
                                unit: "rounds/s".to_string(),
                            });

                            progress.store(2, Ordering::Relaxed);
                            let (multi, _) = cpu_score(threads, Duration::from_millis(1500));
                            out.push(BenchResult {
                                name: format!("CPU {threads} threads"),
                                value: format!("{multi:.0} rounds/s"),
                                detail: format!("scaling {:.1}x", multi / single.max(1.0)),
                                score: (multi / (60.0 * threads as f64)) as f32,
                                unit: "rounds/s".to_string(),
                            });

                            progress.store(3, Ordering::Relaxed);
                            let memory = memory_speed();
                            out.push(BenchResult {
                                name: "Memory".to_string(),
                                value: format!("{memory:.0} MB/s"),
                                detail: "64 MB write plus read".to_string(),
                                score: (memory / 100.0) as f32,
                                unit: "MB/s".to_string(),
                            });

                            progress.store(4, Ordering::Relaxed);
                            match disk_speed() {
                                Ok((write, read)) => {
                                    out.push(BenchResult {
                                        name: "Disk write".to_string(),
                                        value: format!("{write:.0} MB/s"),
                                        detail: "32 MB sequential write".to_string(),
                                        score: (write / 100.0) as f32,
                                        unit: "MB/s".to_string(),
                                    });
                                    out.push(BenchResult {
                                        name: "Disk read".to_string(),
                                        value: format!("{read:.0} MB/s"),
                                        detail: "32 MB sequential read".to_string(),
                                        score: (read / 100.0) as f32,
                                        unit: "MB/s".to_string(),
                                    });
                                }
                                Err(e) => out.push(BenchResult {
                                    name: "Disk".to_string(),
                                    value: "unavailable".to_string(),
                                    detail: e,
                                    score: 0.0,
                                    unit: String::new(),
                                }),
                            }
                            progress.store(5, Ordering::Relaxed);
                            out
                        });
                    }
                });
                if self.job.is_running() {
                    ui.add_space(8.0);
                    ui::progress_bar(ui, self.progress.load(Ordering::Relaxed) as f32 / 5.0, p.accent);
                }
                if let Some(message) = &self.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(message).font(font(12.0, "medium")).color(p.danger));
                }
            });
            ui.add_space(12.0);

            if self.results.is_empty() {
                ui::card(ui, |ui| {
                    ui::empty_state(ui, "trophy", "No result yet", "Run the benchmark to see the scores");
                });
                return;
            }

            let peak = self.results.iter().map(|r| r.score).fold(0.1f32, f32::max);
            ui::card_flush(ui, |ui| {
                for result in &self.results {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::hover());
                    if resp.hovered() {
                        ui.painter().rect_filled(rect, crate::theme::rounding(0), p.card_hover);
                    }
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(4.0)));
                    child.horizontal(|ui| {
                        let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                        icons::paint_at(ui, icon_rect.shrink(3.0), "trophy", p.accent);
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&result.name).font(font(13.0, "semibold")).color(p.text));
                            ui.label(RichText::new(&result.detail).font(font(11.0, "medium")).color(p.faint));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(&result.value).font(font(14.0, "semibold")).color(p.text));
                            ui.add_space(8.0);
                            let width = (rect.width() * 0.3).clamp(60.0, 220.0);
                            ui.allocate_ui_with_layout(Vec2::new(width, 20.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                                ui.add_space(6.0);
                                ui::progress_bar(ui, result.score / peak, p.accent);
                            });
                        });
                    });
                }
            });
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(Benchmark::default()));
}
