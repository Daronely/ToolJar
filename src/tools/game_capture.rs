//! Screenshot and gameplay recording.
//!
//! Screenshots are written as PNG, recordings as GIF. Both are produced
//! locally with GDI and the bundled encoder; no external tool is needed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::tools::screenshot;
use crate::ui;

pub struct GameCapture {
    shot_job: Job<Result<(PathBuf, image::RgbaImage), String>>,
    record_job: Job<Result<PathBuf, String>>,
    progress: Arc<AtomicUsize>,
    total_frames: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    last_shot: Option<(PathBuf, egui::TextureHandle)>,
    last_video: Option<PathBuf>,
    fps: u32,
    seconds: u32,
    scale: u32,
    error: Option<String>,
}

impl Default for GameCapture {
    fn default() -> Self {
        Self {
            shot_job: Job::default(),
            record_job: Job::default(),
            progress: Arc::new(AtomicUsize::new(0)),
            total_frames: Arc::new(AtomicUsize::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            last_shot: None,
            last_video: None,
            fps: 15,
            seconds: 10,
            scale: 50,
            error: None,
        }
    }
}

/// Folder that receives captures, created on demand.
fn output_dir(video: bool) -> PathBuf {
    let base = if video {
        dirs::video_dir().or_else(dirs::picture_dir)
    } else {
        dirs::picture_dir()
    }
    .or_else(dirs::download_dir)
    .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("ToolJar");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

impl GameCapture {
    fn take_screenshot(&mut self, ctx: &egui::Context) {
        if self.shot_job.is_running() {
            return;
        }
        let egui_ctx = ctx.clone();
        self.error = None;
        self.shot_job = Job::spawn(&egui_ctx, || {
            let region = screenshot::virtual_screen()
                .or_else(screenshot::primary_screen)
                .ok_or_else(|| "no screen was found".to_string())?;
            let image = screenshot::capture(region)?;
            let path = output_dir(false).join(format!("ToolJar-{}.png", stamp()));
            image.save(&path).map_err(|e| format!("could not save the screenshot: {e}"))?;
            Ok((path, image))
        });
    }

    fn start_recording(&mut self, ctx: &egui::Context) {
        if self.record_job.is_running() {
            return;
        }
        let fps = self.fps.clamp(2, 30);
        let seconds = self.seconds.clamp(1, 120);
        let scale = self.scale.clamp(10, 100);
        let egui_ctx = ctx.clone();
        self.progress.store(0, Ordering::Relaxed);
        self.total_frames.store((fps * seconds) as usize, Ordering::Relaxed);
        self.cancel.store(false, Ordering::Relaxed);
        self.error = None;

        let progress = self.progress.clone();
        let cancel = self.cancel.clone();
        self.record_job = Job::spawn(&egui_ctx, move || {
            let region = screenshot::virtual_screen()
                .or_else(screenshot::primary_screen)
                .ok_or_else(|| "no screen was found".to_string())?;
            let path = output_dir(true).join(format!("ToolJar-{}.gif", stamp()));
            let file = std::fs::File::create(&path).map_err(|e| format!("could not create the file: {e}"))?;
            let mut encoder = image::codecs::gif::GifEncoder::new(std::io::BufWriter::new(file));
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .map_err(|e| e.to_string())?;

            let interval = Duration::from_millis(1000 / fps as u64);
            let frames = fps * seconds;
            let mut next = Instant::now();
            for index in 0..frames {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let image = screenshot::capture(region)?;
                let target_width = (image.width() * scale / 100).max(16);
                let target_height = (image.height() * scale / 100).max(16);
                let small = image::imageops::resize(&image, target_width, target_height, image::imageops::FilterType::Triangle);
                let frame = image::Frame::from_parts(small, 0, 0, image::Delay::from_numer_denom_ms(1000 / fps, 1));
                encoder.encode_frame(frame).map_err(|e| format!("could not encode a frame: {e}"))?;
                progress.store(index as usize + 1, Ordering::Relaxed);

                next += interval;
                let now = Instant::now();
                if next > now {
                    std::thread::sleep(next - now);
                } else {
                    next = now;
                }
            }
            drop(encoder);
            Ok(path)
        });
    }
}

impl Tool for GameCapture {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "game-capture",
            "Screenshot & Recording",
            "Capture the screen and record gameplay",
            "video",
            Tab::Gaming,
        )
        .with_keywords(&["screenshot", "record", "capture", "gif", "gameplay", "clip"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();

        if let Some(result) = self.shot_job.poll() {
            match result {
                Ok((path, image)) => {
                    let texture = ui.ctx().load_texture(
                        "tooljar_capture_preview",
                        egui::ColorImage::from_rgba_unmultiplied(
                            [image.width() as usize, image.height() as usize],
                            image.as_raw(),
                        ),
                        egui::TextureOptions::LINEAR,
                    );
                    ctx.toasts.success(format!("Saved {}", path.display()));
                    self.last_shot = Some((path, texture));
                }
                Err(e) => {
                    self.error = Some(e.clone());
                    ctx.toasts.error(e);
                }
            }
        }
        if let Some(result) = self.record_job.poll() {
            match result {
                Ok(path) => {
                    ctx.toasts.success(format!("Recording saved to {}", path.display()));
                    self.last_video = Some(path);
                }
                Err(e) => {
                    self.error = Some(e.clone());
                    ctx.toasts.error(e);
                }
            }
        }

        ui::scroll_area(ui, "game_capture_scroll", |ui| {
            let wide = ui.available_width() > 820.0;
            if wide {
                ui::split_columns(ui, 2, |column, index| {
                    if index == 0 {
                        self.screenshot_card(column, ctx);
                    } else {
                        self.recording_card(column, ctx);
                    }
                });
            } else {
                self.screenshot_card(ui, ctx);
                ui.add_space(12.0);
                self.recording_card(ui, ctx);
            }

            if let Some(message) = &self.error {
                ui.add_space(10.0);
                ui.label(RichText::new(message).font(font(12.0, "medium")).color(p.danger));
            }

            if let Some((path, texture)) = &self.last_shot {
                ui.add_space(12.0);
                ui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui::card_title(ui, "Last screenshot");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui::secondary_button(ui, "Open").clicked() {
                                let _ = open::that_detached(path);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let size = texture.size_vec2();
                    let max_width = ui.available_width();
                    let scale = (max_width / size.x).min(1.0);
                    let (rect, _) = ui.allocate_exact_size(size * scale, Sense::hover());
                    ui.painter().image(
                        texture.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                    ui.add_space(4.0);
                    ui.label(RichText::new(path.to_string_lossy()).font(crate::theme::mono(11.0)).color(p.faint));
                });
            }
        });
    }
}

impl GameCapture {
    fn screenshot_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "camera", 16.0, p.accent);
                ui.add_space(4.0);
                ui::card_title(ui, "Screenshot");
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new("Captures every monitor and saves a PNG in your Pictures folder.")
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                let busy = self.shot_job.is_running();
                if ui::primary_button(ui, if busy { "Capturing..." } else { "Take screenshot" }).clicked() {
                    self.take_screenshot(ctx.egui);
                }
                if ui::secondary_button(ui, "Open folder").clicked() {
                    let _ = open::that_detached(output_dir(false));
                }
            });
        });
    }

    fn recording_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "video", 16.0, p.accent);
                ui.add_space(4.0);
                ui::card_title(ui, "Gameplay recording");
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new("Records the screen to a GIF. Lower the resolution and frame rate for smaller files.")
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(8.0);
            for (label, slider) in [
                ("Frame rate", egui::Slider::new(&mut self.fps, 2..=30).suffix(" fps")),
                ("Length", egui::Slider::new(&mut self.seconds, 1..=60).suffix(" s")),
                ("Resolution", egui::Slider::new(&mut self.scale, 10..=100).suffix(" %")),
            ] {
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(90.0, 20.0), egui::Label::new(RichText::new(label).font(font(12.0, "medium")).color(p.muted)));
                    let width = (ui.available_width() - 4.0).max(80.0);
                    ui.add_sized(Vec2::new(width, 20.0), slider);
                });
            }
            ui.add_space(10.0);

            let recording = self.record_job.is_running();
            if recording {
                let done = self.progress.load(Ordering::Relaxed);
                let total = self.total_frames.load(Ordering::Relaxed).max(1);
                ui::progress_bar(ui, done as f32 / total as f32, p.accent);
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Frame {done} of {total}")).font(font(12.0, "medium")).color(p.muted),
                );
                ui.add_space(6.0);
            }
            ui.horizontal_wrapped(|ui| {
                if !recording {
                    if ui::primary_button(ui, "Start recording").clicked() {
                        self.start_recording(ctx.egui);
                    }
                } else if ui::danger_button(ui, "Stop").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
                if ui::secondary_button(ui, "Open folder").clicked() {
                    let _ = open::that_detached(output_dir(true));
                }
            });
            if let Some(path) = &self.last_video {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("Last clip: {}", path.display()))
                        .font(font(12.0, "medium"))
                        .color(p.success),
                );
            }
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(GameCapture::default()));
}
