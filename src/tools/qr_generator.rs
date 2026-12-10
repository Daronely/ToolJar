//! QR Generator tool.
//!
//! Encodes text or a URL into a QR code, shows it as an SVG preview and
//! exports it as SVG or PNG. Everything is computed locally.

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};
use qrcode::render::svg;
use qrcode::{Color as ModuleColor, EcLevel, QrCode};
use std::time::{Duration, Instant};

use crate::icons;
use crate::registry::Registry;
use crate::theme::{self, font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const HISTORY_LIMIT: usize = 8;
/// Quiet zone in modules, the same value the SVG renderer uses.
const QUIET_MODULES: usize = 4;
/// Upper bound for exported rasters so a huge module size cannot exhaust memory.
const MAX_RASTER_SIDE: u32 = 4096;
/// Upper bound for preview textures (the GPU texture limit is usually larger).
const MAX_PREVIEW_SIDE: u32 = 1024;

struct EcOption {
    label: &'static str,
    detail: &'static str,
    level: EcLevel,
}

const EC_OPTIONS: [EcOption; 4] = [
    EcOption { label: "L", detail: "Low: recovers about 7 percent of a damaged code", level: EcLevel::L },
    EcOption { label: "M", detail: "Medium: recovers about 15 percent of a damaged code", level: EcLevel::M },
    EcOption { label: "Q", detail: "Quartile: recovers about 25 percent of a damaged code", level: EcLevel::Q },
    EcOption { label: "H", detail: "High: recovers about 30 percent of a damaged code", level: EcLevel::H },
];

/// One entry of the short history of generated codes.
struct HistoryItem {
    text: String,
    ec: usize,
    module_size: u32,
    quiet_zone: bool,
}

pub struct QrGenerator {
    text: String,
    ec: usize,
    module_size: u32,
    quiet_zone: bool,
    /// Rendered SVG document of the current code.
    svg: String,
    /// Unique `bytes://` uri of the current SVG (the loader never overwrites).
    uri: String,
    uri_counter: u64,
    /// Number of modules per side, zero when there is no code.
    modules: usize,
    /// Row major matrix, `true` is a dark module.
    matrix: Vec<bool>,
    error: Option<String>,
    /// True when the SVG loader produced an image for the current uri.
    svg_ready: bool,
    /// Raster preview used when no SVG loader is installed.
    fallback: Option<egui::TextureHandle>,
    history: Vec<HistoryItem>,
    /// Key of the state that produced the current code.
    current_key: String,
    /// Key waiting to be recorded in the history once the input settles.
    pending_key: Option<String>,
    pending_since: Option<Instant>,
    job: Job<Result<String, String>>,
    confirm_clear: ui::Confirm,
}

impl Default for QrGenerator {
    fn default() -> Self {
        Self {
            text: String::new(),
            ec: 1,
            module_size: 8,
            quiet_zone: true,
            svg: String::new(),
            uri: String::new(),
            uri_counter: 0,
            modules: 0,
            matrix: Vec::new(),
            error: None,
            svg_ready: false,
            fallback: None,
            history: Vec::new(),
            current_key: String::new(),
            pending_key: None,
            pending_since: None,
            job: Job::default(),
            confirm_clear: ui::Confirm::new("Clear history", "Remove every code from the QR history?").with_yes("Clear"),
        }
    }
}

impl QrGenerator {
    fn key(&self) -> String {
        format!("{}\u{1}{}\u{1}{}\u{1}{}", self.text, self.ec, self.module_size, self.quiet_zone)
    }

    /// Encode the current input and refresh the preview.
    fn regenerate(&mut self, egui_ctx: &egui::Context) {
        if !self.uri.is_empty() {
            egui_ctx.forget_image(&self.uri);
            self.uri.clear();
        }
        self.error = None;
        self.svg.clear();
        self.matrix.clear();
        self.modules = 0;
        self.svg_ready = false;
        self.fallback = None;

        if self.text.is_empty() {
            return;
        }

        let level = EC_OPTIONS[self.ec.min(EC_OPTIONS.len() - 1)].level;
        let code = match QrCode::with_error_correction_level(self.text.as_bytes(), level) {
            Ok(code) => code,
            Err(e) => {
                self.error = Some(format!("This text cannot be encoded: {e}."));
                return;
            }
        };

        let width = code.width();
        let matrix: Vec<bool> = code.to_colors().iter().map(|c| *c == ModuleColor::Dark).collect();
        let size = self.module_size.clamp(1, 32);
        let document = code
            .render::<svg::Color<'_>>()
            .module_dimensions(size, size)
            .dark_color(svg::Color("#000000"))
            .light_color(svg::Color("#ffffff"))
            .quiet_zone(self.quiet_zone)
            .build();

        // A fresh uri per code: the built in bytes loader never replaces bytes
        // that are already registered under the same uri.
        self.uri_counter += 1;
        let uri = format!("bytes://tooljar/qr/{}.svg", self.uri_counter);

        let bytes = document.clone().into_bytes();
        egui_ctx.include_bytes(uri.clone(), bytes);
        // Rasterise a preview sized for the widget instead of the full document.
        let hint = egui::load::SizeHint::Size(360, 360);
        let ready = egui_ctx.try_load_image(&uri, hint).is_ok();

        if !ready {
            let preview = rasterize(width, &matrix, 6, self.quiet_zone, MAX_PREVIEW_SIDE);
            self.fallback = Some(egui_ctx.load_texture(
                "tooljar-qr-fallback",
                color_image(&preview),
                egui::TextureOptions::NEAREST,
            ));
        }

        self.svg = document;
        self.uri = uri;
        self.svg_ready = ready;
        self.modules = width;
        self.matrix = matrix;
    }

    fn push_history(&mut self) {
        if self.text.is_empty() || self.error.is_some() || self.modules == 0 {
            return;
        }
        let item = HistoryItem {
            text: self.text.clone(),
            ec: self.ec,
            module_size: self.module_size,
            quiet_zone: self.quiet_zone,
        };
        if let Some(first) = self.history.first() {
            if first.text == item.text && first.ec == item.ec && first.module_size == item.module_size && first.quiet_zone == item.quiet_zone {
                return;
            }
        }
        self.history.retain(|h| !(h.text == item.text && h.ec == item.ec));
        self.history.insert(0, item);
        self.history.truncate(HISTORY_LIMIT);
    }

    fn input_card(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Content");
            ui.add_space(4.0);
            ui.add(
                egui::TextEdit::multiline(&mut self.text)
                    .hint_text("Text or URL to encode")
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .font(theme::mono(13.0)),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(format!("{} characters", self.text.chars().count()))
                    .font(font(12.0, "medium"))
                    .color(p.faint),
            );

            ui::section_label(ui, "Error correction");
            ui.horizontal_wrapped(|ui| {
                for (index, option) in EC_OPTIONS.iter().enumerate() {
                    ui.selectable_value(&mut self.ec, index, option.label)
                        .on_hover_text(option.detail);
                }
                ui.add_space(4.0);
                ui.label(RichText::new(EC_OPTIONS[self.ec.min(EC_OPTIONS.len() - 1)].detail).font(font(12.0, "medium")).color(p.muted));
            });

            ui::section_label(ui, "Module size");
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Slider::new(&mut self.module_size, 2..=24).suffix(" px"));
                ui.label(RichText::new("Size of one module in the SVG and PNG output").font(font(12.0, "medium")).color(p.muted));
            });
            ui.add_space(4.0);
            ui::switch_row(ui, "Quiet zone", "Keep the white border that scanners expect", &mut self.quiet_zone);

            if let Some(error) = &self.error {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    icons::show(ui, "alert-circle", 15.0, p.danger);
                    ui.label(RichText::new(error).color(p.danger));
                });
            }
        });
    }

    fn preview_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Preview");
            ui.add_space(6.0);
            let side = ui.available_width().clamp(120.0, 360.0);
            if self.modules == 0 {
                ui.add_space(20.0);
                ui::empty_state(ui, "qr-code", "Nothing to encode", "Type some text or paste a URL to build a code.");
            } else {
                egui::Frame::none()
                    .fill(egui::Color32::WHITE)
                    .rounding(theme::rounding(theme::radius()))
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            if self.svg_ready {
                                ui.add(
                                    egui::Image::from_bytes(self.uri.clone(), self.svg.clone().into_bytes())
                                        .fit_to_exact_size(Vec2::splat(side - 20.0)),
                                );
                            } else if let Some(texture) = &self.fallback {
                                ui.add(egui::Image::from_texture(texture).fit_to_exact_size(Vec2::splat(side - 20.0)));
                            }
                        });
                    });
                ui.add_space(6.0);
                let total = self.modules + if self.quiet_zone { QUIET_MODULES * 2 } else { 0 };
                ui.label(
                    RichText::new(format!(
                        "{} x {} modules, {} x {} px at the current module size",
                        self.modules,
                        self.modules,
                        total * self.module_size as usize,
                        total * self.module_size as usize
                    ))
                    .font(font(12.0, "medium"))
                    .color(p.muted),
                );
                if !self.svg_ready {
                    ui.label(
                        RichText::new("The SVG loader is not installed, showing a raster preview instead.")
                            .font(font(12.0, "medium"))
                            .color(p.faint),
                    );
                }
            }

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let enabled = self.modules > 0 && !self.job.is_running();
                if ui.add_enabled(enabled, egui::Button::new("Save SVG")).clicked() {
                    let document = self.svg.clone();
                    self.job = Job::spawn(ctx.egui, move || {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("SVG image", &["svg"])
                            .set_file_name("qrcode.svg")
                            .save_file()
                        else {
                            return Ok(String::new());
                        };
                        std::fs::write(&path, document.as_bytes())
                            .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
                        Ok(format!("Saved {}", path.display()))
                    });
                }
                if ui.add_enabled(enabled, egui::Button::new("Save PNG")).clicked() {
                    let matrix = self.matrix.clone();
                    let width = self.modules;
                    let module_size = self.module_size;
                    let quiet = self.quiet_zone;
                    self.job = Job::spawn(ctx.egui, move || {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("PNG image", &["png"])
                            .set_file_name("qrcode.png")
                            .save_file()
                        else {
                            return Ok(String::new());
                        };
                        let raster = rasterize(width, &matrix, module_size, quiet, MAX_RASTER_SIDE);
                        raster
                            .save_with_format(&path, image::ImageFormat::Png)
                            .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
                        Ok(format!("Saved {}", path.display()))
                    });
                }
                if ui::secondary_button(ui, "Copy SVG").clicked() && self.modules > 0 {
                    ui::copy_text(ui, self.svg.clone());
                    ctx.toasts.success("SVG copied to the clipboard");
                }
            });
            if self.job.is_running() {
                ui.add_space(4.0);
                ui.label(RichText::new("Working...").font(font(12.0, "medium")).color(p.muted));
            }
        });
    }

    fn history_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Recent codes");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() && !self.history.is_empty() {
                        if ctx.config.confirm_destructive {
                            self.confirm_clear.open = true;
                        } else {
                            self.history.clear();
                        }
                    }
                });
            });
            ui.add_space(4.0);
            if self.history.is_empty() {
                ui.label(RichText::new("Codes you generate appear here.").color(p.muted));
                return;
            }
            let mut restore: Option<usize> = None;
            for (index, item) in self.history.iter().enumerate() {
                let preview: String = item.text.replace('\n', " ");
                let preview = crate::util::truncate_middle(&preview, 56);
                ui.horizontal(|ui| {
                    let badge_width = 170.0;
                    let label_width = (ui.available_width() - badge_width).max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_width, 20.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let label = ui.add(
                                egui::Label::new(RichText::new(preview).font(theme::mono(12.0)).color(p.text))
                                    .sense(Sense::click())
                                    .truncate(),
                            );
                            if label.clicked() {
                                restore = Some(index);
                            }
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui::badge(ui, &format!("{} px", item.module_size), p.muted);
                        ui::badge(ui, EC_OPTIONS[item.ec.min(EC_OPTIONS.len() - 1)].label, p.accent);
                    });
                });
                if index + 1 < self.history.len() {
                    ui::soft_separator(ui);
                }
            }
            if let Some(index) = restore {
                if let Some(item) = self.history.get(index) {
                    self.text = item.text.clone();
                    self.ec = item.ec;
                    self.module_size = item.module_size;
                    self.quiet_zone = item.quiet_zone;
                }
            }
        });
    }
}

impl Tool for QrGenerator {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("qr-generator", "QR Generator", "Create QR codes as SVG or PNG", "qr-code", Tab::More)
            .with_keywords(&["qr", "barcode", "svg"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if let Some(result) = self.job.poll() {
            match result {
                Ok(message) => {
                    if !message.is_empty() {
                        ctx.toasts.success(message);
                    }
                }
                Err(error) => ctx.toasts.error(error),
            }
        }

        let key = self.key();
        if key != self.current_key {
            self.current_key = key.clone();
            self.regenerate(ctx.egui);
            self.pending_key = Some(key);
            self.pending_since = Some(Instant::now());
        }

        // Record the code in the history once the input has settled.
        if let (Some(pending), Some(since)) = (self.pending_key.clone(), self.pending_since) {
            if since.elapsed() >= Duration::from_millis(1200) {
                self.pending_key = None;
                self.pending_since = None;
                if pending == self.current_key {
                    self.push_history();
                }
            } else {
                ctx.egui.request_repaint_after(Duration::from_millis(250));
            }
        }

        let mut confirmed = false;
        self.confirm_clear.show(ctx.egui, || confirmed = true);
        if confirmed {
            self.history.clear();
        }

        ui::scroll_area(ui, "qr_generator", |ui| {
            if ui.available_width() > 700.0 {
                ui::split_columns(ui, 2, |column, index| {
                    if index == 0 {
                        self.input_card(column);
                    } else {
                        self.preview_card(column, ctx);
                    }
                });
            } else {
                self.input_card(ui);
                self.preview_card(ui, ctx);
            }
            ui.add_space(10.0);
            self.history_card(ui, ctx);
        });
    }
}

/// Rasterise the module matrix into an RGBA image.
fn rasterize(width: usize, matrix: &[bool], module_size: u32, quiet_zone: bool, max_side: u32) -> image::RgbaImage {
    let quiet = if quiet_zone { QUIET_MODULES } else { 0 };
    let total = (width + quiet * 2).max(1) as u32;
    let module = module_size.clamp(1, 32).min((max_side / total).max(1));
    let side = total * module;
    let mut buffer = vec![255u8; (side as usize) * (side as usize) * 4];
    for y in 0..width {
        for x in 0..width {
            if !matrix.get(y * width + x).copied().unwrap_or(false) {
                continue;
            }
            let left = (x as u32 + quiet as u32) * module;
            let top = (y as u32 + quiet as u32) * module;
            for row in top..top + module {
                let start = ((row as usize) * (side as usize) + left as usize) * 4;
                let end = start + (module as usize) * 4;
                for pixel in buffer[start..end].chunks_exact_mut(4) {
                    pixel[0] = 0;
                    pixel[1] = 0;
                    pixel[2] = 0;
                    pixel[3] = 255;
                }
            }
        }
    }
    image::RgbaImage::from_raw(side, side, buffer).unwrap_or_else(|| image::RgbaImage::new(1, 1))
}

/// Convert an RGBA image into an egui colour image.
fn color_image(image: &image::RgbaImage) -> egui::ColorImage {
    let (width, height) = image.dimensions();
    egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], image.as_raw())
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(QrGenerator::default()));
}
