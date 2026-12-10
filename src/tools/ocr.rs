//! OCR tool.
//!
//! Recognises text in images fully locally. The primary engine is the Windows
//! OCR engine through WinRT (`Windows.Media.Ocr`); when a Tesseract executable
//! is available it can be used as a secondary engine.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Align, Color32, Layout, Rect, RichText, Sense, Ui, Vec2};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{file_name, truncate_middle};

/// Longest side kept when decoding an image for recognition.
const MAX_SIDE: u32 = 2400;
/// Longest side of the preview texture.
const PREVIEW_SIDE: u32 = 1000;

/// One recognised word with its bounding box, in OCR bitmap pixels.
#[derive(Clone)]
struct WordBox {
    text: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// One recognised line of text.
#[derive(Clone)]
struct LineInfo {
    text: String,
    words: Vec<WordBox>,
}

/// Result of a recognition run.
struct Outcome {
    text: String,
    lines: Vec<LineInfo>,
    language: String,
    engine: String,
    bitmap_width: u32,
    bitmap_height: u32,
}

/// An installed recogniser language.
#[derive(Clone)]
struct LangInfo {
    tag: String,
    display: String,
}

/// A decoded image, kept for preview and for recognition.
struct LoadedImage {
    path: PathBuf,
    width: u32,
    height: u32,
    rgba: Arc<Vec<u8>>,
    preview: Vec<u8>,
    preview_width: u32,
    preview_height: u32,
    original: (u32, u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Engine {
    Windows,
    Tesseract,
}

pub struct OcrTool {
    image: Option<LoadedImage>,
    texture: Option<egui::TextureHandle>,
    load_job: Job<Result<LoadedImage, String>>,
    load_error: Option<String>,

    languages: Vec<LangInfo>,
    languages_loaded: bool,
    language_job: Job<Result<Vec<LangInfo>, String>>,
    language_error: Option<String>,
    selected_language: Option<String>,

    engine: Engine,
    tesseract_path: Option<PathBuf>,
    tesseract_input: String,
    tesseract_lang: String,
    show_tesseract_config: bool,

    job: Job<Result<Outcome, String>>,
    outcome: Option<Outcome>,
    text: String,
    editing: bool,
    show_boxes: bool,
    error: Option<String>,
}

impl Default for OcrTool {
    fn default() -> Self {
        Self {
            image: None,
            texture: None,
            load_job: Job::default(),
            load_error: None,
            languages: Vec::new(),
            languages_loaded: false,
            language_job: Job::default(),
            language_error: None,
            selected_language: None,
            engine: Engine::Windows,
            tesseract_path: detect_tesseract(),
            tesseract_input: String::new(),
            tesseract_lang: "eng".to_string(),
            show_tesseract_config: false,
            job: Job::default(),
            outcome: None,
            text: String::new(),
            editing: false,
            show_boxes: true,
            error: None,
        }
    }
}

impl Tool for OcrTool {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("ocr", "OCR", "Extract text from images with the Windows OCR engine", "scan-text", Tab::Files)
            .with_keywords(&["text recognition", "image to text", "persian", "arabic", "scan"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.poll(ctx);

        ui::scroll_area(ui, "ocr_scroll", |ui| {
            self.source_card(ui, ctx);
            self.engine_card(ui, ctx);
            if self.image.is_some() {
                self.preview_card(ui);
                self.result_card(ui, ctx);
            }
        });
    }
}

impl OcrTool {
    fn poll(&mut self, ctx: &mut ToolCtx) {
        if let Some(result) = self.load_job.poll() {
            match result {
                Ok(image) => {
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [image.preview_width as usize, image.preview_height as usize],
                        &image.preview,
                    );
                    self.texture = Some(ctx.egui.load_texture("ocr_preview", color, egui::TextureOptions::LINEAR));
                    self.image = Some(image);
                    self.load_error = None;
                    self.outcome = None;
                    self.text.clear();
                    self.error = None;
                }
                Err(e) => {
                    self.image = None;
                    self.texture = None;
                    self.load_error = Some(e);
                }
            }
        }

        if let Some(result) = self.language_job.poll() {
            match result {
                Ok(languages) => {
                    self.languages = languages;
                    self.language_error = None;
                }
                Err(e) => {
                    self.languages.clear();
                    self.language_error = Some(e);
                }
            }
            self.languages_loaded = true;
        }

        if let Some(result) = self.job.poll() {
            match result {
                Ok(outcome) => {
                    self.text = outcome.text.clone();
                    self.error = None;
                    self.outcome = Some(outcome);
                }
                Err(e) => {
                    self.error = Some(e);
                }
            }
        }
    }

    fn ensure_languages(&mut self, ctx: &mut ToolCtx) {
        if self.languages_loaded || self.language_job.is_running() {
            return;
        }
        let egui = ctx.egui.clone();
        self.language_job = Job::spawn(&egui, win::available_languages);
    }

    fn open_image(&mut self, ctx: &mut ToolCtx) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Open an image")
            .add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"])
            .pick_file()
        else {
            return;
        };
        self.load_error = None;
        let egui = ctx.egui.clone();
        self.load_job = Job::spawn(&egui, move || decode_image(&path));
    }

    fn start_recognize(&mut self, ctx: &mut ToolCtx) {
        let Some(image) = self.image.as_ref() else {
            return;
        };
        let rgba = image.rgba.clone();
        let (width, height) = (image.width, image.height);
        let _path = image.path.clone();
        let engine = self.engine;
        let language = self.selected_language.clone();
        let tesseract = self.tesseract_path.clone();
        let tesseract_lang = self.tesseract_lang.clone();
        self.error = None;
        let egui = ctx.egui.clone();
        self.job = Job::spawn(&egui, move || match engine {
            Engine::Windows => recognise_windows(rgba, width, height, language),
            Engine::Tesseract => recognise_tesseract(rgba, width, height, tesseract, tesseract_lang),
        });
    }

    fn source_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Image");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let busy = self.load_job.is_running();
                    if ui.add_enabled(!busy, egui::Button::new("Open image")).clicked() {
                        self.open_image(ctx);
                    }
                    if self.image.is_some() && ui::secondary_button(ui, "Clear").clicked() {
                        self.image = None;
                        self.texture = None;
                        self.outcome = None;
                        self.text.clear();
                        self.error = None;
                    }
                });
            });
            ui.add_space(4.0);
            match self.image.as_ref() {
                Some(image) => {
                    ui.label(RichText::new(file_name(&image.path)).font(theme::font(13.0, "semibold")).color(palette().text));
                    ui.label(
                        RichText::new(format!(
                            "{} x {} pixels (loaded as {} x {})",
                            image.original.0, image.original.1, image.width, image.height
                        ))
                        .font(theme::font(12.0, "medium"))
                        .color(palette().muted),
                    );
                    ui.label(
                        RichText::new(truncate_middle(&image.path.to_string_lossy(), 80))
                            .font(theme::font(11.0, "medium"))
                            .color(palette().faint),
                    );
                }
                None => ui::empty_state(
                    ui,
                    "image",
                    "No image loaded",
                    "Open a PNG, JPEG, BMP, GIF or WebP file to recognise its text.",
                ),
            }
            if self.load_job.is_running() {
                ui.add_space(6.0);
                ui.label(RichText::new("Decoding image...").color(palette().muted));
            }
            if let Some(error) = self.load_error.clone() {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(palette().danger));
            }
        });
        ui.add_space(8.0);
    }

    fn engine_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.ensure_languages(ctx);
        let p = palette();
        let has_tesseract = self.tesseract_path.is_some();
        if !has_tesseract && self.engine == Engine::Tesseract {
            self.engine = Engine::Windows;
        }

        ui::card(ui, |ui| {
            ui::card_title(ui, "Recognition");
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("Engine").color(p.muted));
                ui.selectable_value(&mut self.engine, Engine::Windows, "Windows OCR");
                if has_tesseract {
                    ui.selectable_value(&mut self.engine, Engine::Tesseract, "Tesseract");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Tesseract settings").clicked() {
                        self.show_tesseract_config = !self.show_tesseract_config;
                    }
                });
            });

            if self.engine == Engine::Windows {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Language").color(p.muted));
                    let selected = match self.selected_language.as_ref() {
                        Some(tag) => self
                            .languages
                            .iter()
                            .find(|l| &l.tag == tag)
                            .map(|l| format!("{} ({})", l.display, l.tag))
                            .unwrap_or_else(|| tag.clone()),
                        None => "User profile languages (default)".to_string(),
                    };
                    let languages = self.languages.clone();
                    egui::ComboBox::from_id_salt("ocr_language")
                        .width(300.0)
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.selected_language, None, "User profile languages (default)");
                            for language in languages.iter() {
                                ui.selectable_value(
                                    &mut self.selected_language,
                                    Some(language.tag.clone()),
                                    format!("{} ({})", language.display, language.tag),
                                );
                            }
                        });
                    if self.language_job.is_running() {
                        ui.label(RichText::new("Listing installed recognisers...").font(theme::font(12.0, "medium")).color(p.faint));
                    }
                });

                if self.languages_loaded && self.languages.is_empty() {
                    ui.add_space(6.0);
                    egui::Frame::none()
                        .fill(p.warning_soft())
                        .rounding(crate::theme::rounding(theme::radius()))
                        .inner_margin(egui::Margin::same(10.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                crate::icons::show(ui, "alert-triangle", 16.0, p.warning);
                                ui.label(RichText::new("No OCR language pack is installed.").font(theme::font(13.0, "semibold")).color(p.text));
                            });
                            ui.label(
                                RichText::new(
                                    "Open Windows Settings > Time & language > Language & region, add the language you need \
                                     (for example Persian or Arabic) and then install its optional feature \"Optical character recognition (OCR)\".",
                                )
                                .font(theme::font(12.0, "medium"))
                                .color(p.muted),
                            );
                        });
                }
                if let Some(error) = self.language_error.clone() {
                    ui.add_space(4.0);
                    ui.label(RichText::new(error).font(theme::font(12.0, "medium")).color(p.danger));
                }
            } else {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Language codes").color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.tesseract_lang)
                            .hint_text("eng, fas, ara or eng+fas")
                            .desired_width(200.0)
                            .font(theme::mono(12.0)),
                    );
                });
            }

            if self.show_tesseract_config {
                ui.add_space(6.0);
                ui::soft_separator(ui);
                ui.add_space(6.0);
                ui.label(RichText::new("Tesseract executable").font(theme::font(12.0, "semibold")).color(p.muted));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.tesseract_input)
                            .hint_text("Path to tesseract.exe, leave empty to auto detect")
                            .desired_width(ui.available_width() - 190.0)
                            .font(theme::mono(12.0)),
                    );
                    if ui::secondary_button(ui, "Browse").clicked() {
                        if let Some(path) = rfd::FileDialog::new().set_title("Pick the tesseract executable").pick_file() {
                            self.tesseract_input = path.to_string_lossy().to_string();
                            self.tesseract_path = Some(path);
                        }
                    }
                    if ui::secondary_button(ui, "Detect").clicked() {
                        self.tesseract_path = detect_tesseract();
                        self.tesseract_input = self
                            .tesseract_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                    }
                });
                match self.tesseract_path.as_ref() {
                    Some(path) => {
                        ui.label(
                            RichText::new(format!("Using {}", path.to_string_lossy()))
                                .font(theme::font(12.0, "medium"))
                                .color(p.muted),
                        );
                    }
                    None => {
                        ui.label(
                            RichText::new("No tesseract executable was found next to ToolJar or in PATH.")
                                .font(theme::font(12.0, "medium"))
                                .color(p.faint),
                        );
                    }
                }
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let busy = self.job.is_running();
                let ready = self.image.is_some() && !busy;
                if ui.add_enabled(ready, egui::Button::new("Recognise text")).clicked() {
                    self.start_recognize(ctx);
                }
                if busy {
                    ui.label(RichText::new("Recognising...").color(p.muted));
                    ui.spinner();
                }
            });
            if let Some(error) = self.error.clone() {
                ui.add_space(6.0);
                ui.label(RichText::new(error).color(p.danger));
            }
        });
        ui.add_space(8.0);
    }

    fn preview_card(&mut self, ui: &mut Ui) {
        let Some(texture) = self.texture.as_ref() else {
            return;
        };
        let p = palette();
        let size = texture.size();
        let texture_id = texture.id();

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Preview");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui::switch_row(ui, "Word boxes", "", &mut self.show_boxes);
                });
            });
            ui.add_space(6.0);

            let available = ui.available_width().max(80.0);
            let scale = (available / size[0] as f32).min(420.0 / size[1] as f32).min(1.0);
            let display = Vec2::new((size[0] as f32 * scale).max(1.0), (size[1] as f32 * scale).max(1.0));
            let (rect, _) = ui.allocate_exact_size(display, Sense::hover());
            ui.painter().image(
                texture_id,
                rect,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );

            if self.show_boxes {
                if let Some(outcome) = self.outcome.as_ref() {
                    let sx = rect.width() / outcome.bitmap_width.max(1) as f32;
                    let sy = rect.height() / outcome.bitmap_height.max(1) as f32;
                    for line in outcome.lines.iter() {
                        for word in line.words.iter() {
                            let box_rect = Rect::from_min_size(
                                egui::pos2(rect.left() + word.x * sx, rect.top() + word.y * sy),
                                Vec2::new((word.w * sx).max(1.0), (word.h * sy).max(1.0)),
                            );
                            ui.painter().rect_stroke(box_rect, egui::Rounding::ZERO, egui::Stroke::new(1.0_f32, p.accent));
                        }
                    }
                }
            }
        });
        ui.add_space(8.0);
    }

    fn result_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let mut copy_all = false;

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Recognised text");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.text.clear();
                        self.outcome = None;
                    }
                    if ui::secondary_button(ui, if self.editing { "Done editing" } else { "Edit text" }).clicked() {
                        self.editing = !self.editing;
                    }
                    if ui::secondary_button(ui, "Save as .txt").clicked() {
                        save_text(ctx, &self.text);
                    }
                    if ui::primary_button(ui, "Copy text").clicked() {
                        copy_all = true;
                    }
                });
            });

            if let Some(outcome) = self.outcome.as_ref() {
                let words: usize = outcome.lines.iter().map(|l| l.words.len()).sum();
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "{}  -  {} lines, {} words  -  language {}",
                        outcome.engine,
                        outcome.lines.len(),
                        words,
                        outcome.language
                    ))
                    .font(theme::font(12.0, "medium"))
                    .color(p.muted),
                );
            }
            ui.add_space(6.0);

            if self.editing {
                ui::code_editor(ui, "ocr_text_editor", &mut self.text, 260.0);
            } else {
                egui::ScrollArea::both()
                    .id_salt("ocr_text_view")
                    .max_height(260.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.text)
                                .font(theme::font(14.0, "medium"))
                                .desired_width(f32::INFINITY)
                                .desired_rows(8)
                                .interactive(false)
                                .frame(false),
                        );
                    });
            }

            if contains_rtl(&self.text) {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    crate::icons::show(ui, "info", 14.0, p.muted);
                    ui.label(
                        RichText::new("Right-to-left scripts are shown unshaped here. Use Copy text and paste into a text editor to read them correctly.")
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                });
            }
        });

        if copy_all {
            ui::copy_text(ui, self.text.clone());
            ctx.toasts.success("Recognised text copied to the clipboard");
        }
    }
}

fn save_text(ctx: &mut ToolCtx, text: &str) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save the recognised text")
        .set_file_name("ocr.txt")
        .add_filter("Text", &["txt"])
        .save_file()
    else {
        return;
    };
    match std::fs::write(&path, text) {
        Ok(()) => ctx.toasts.success(format!("Saved {}", file_name(&path))),
        Err(e) => ctx.toasts.error(format!("Could not save the file: {e}")),
    }
}

fn contains_rtl(text: &str) -> bool {
    text.chars().any(|c| {
        let code = c as u32;
        (0x0600..=0x06ff).contains(&code)
            || (0x0750..=0x077f).contains(&code)
            || (0x08a0..=0x08ff).contains(&code)
            || (0xfb50..=0xfdff).contains(&code)
            || (0xfe70..=0xfeff).contains(&code)
    })
}

fn decode_image(path: &Path) -> Result<LoadedImage, String> {
    let decoded = image::open(path).map_err(|e| format!("Could not decode the image: {e}"))?;
    let original = (decoded.width(), decoded.height());
    if original.0 == 0 || original.1 == 0 {
        return Err("The image is empty.".to_string());
    }

    let longest = original.0.max(original.1);
    let full = if longest > MAX_SIDE {
        let scale = MAX_SIDE as f32 / longest as f32;
        let width = ((original.0 as f32 * scale) as u32).max(1);
        let height = ((original.1 as f32 * scale) as u32).max(1);
        decoded.resize(width, height, image::imageops::FilterType::Lanczos3)
    } else {
        decoded
    };

    let rgba = full.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());

    let preview_image = if width.max(height) > PREVIEW_SIDE {
        let scale = PREVIEW_SIDE as f32 / width.max(height) as f32;
        let pw = ((width as f32 * scale) as u32).max(1);
        let ph = ((height as f32 * scale) as u32).max(1);
        full.resize(pw, ph, image::imageops::FilterType::Triangle)
    } else {
        full.clone()
    };
    let preview = preview_image.to_rgba8();
    let (preview_width, preview_height) = (preview.width(), preview.height());

    Ok(LoadedImage {
        path: path.to_path_buf(),
        width,
        height,
        rgba: Arc::new(rgba.into_raw()),
        preview: preview.into_raw(),
        preview_width,
        preview_height,
        original,
    })
}

/// Shrink an RGBA buffer so that its longest side is at most `max`.
fn downscale(rgba: &[u8], width: u32, height: u32, max: u32) -> (Vec<u8>, u32, u32) {
    if max == 0 || width.max(height) <= max {
        return (rgba.to_vec(), width, height);
    }
    let Some(buffer) = image::RgbaImage::from_raw(width, height, rgba.to_vec()) else {
        return (rgba.to_vec(), width, height);
    };
    let scale = max as f32 / width.max(height) as f32;
    let new_width = ((width as f32 * scale) as u32).max(1);
    let new_height = ((height as f32 * scale) as u32).max(1);
    let resized = image::DynamicImage::ImageRgba8(buffer).resize(new_width, new_height, image::imageops::FilterType::Lanczos3);
    let out = resized.to_rgba8();
    let (w, h) = (out.width(), out.height());
    (out.into_raw(), w, h)
}

fn recognise_windows(rgba: Arc<Vec<u8>>, width: u32, height: u32, language: Option<String>) -> Result<Outcome, String> {
    let max = win::max_dimension();
    let (pixels, width, height) = downscale(&rgba, width, height, max);
    let result = win::recognise(&pixels, width, height, language.as_deref())?;
    Ok(Outcome {
        text: result.text,
        lines: result.lines,
        language: result.language,
        engine: "Windows OCR".to_string(),
        bitmap_width: width,
        bitmap_height: height,
    })
}

fn recognise_tesseract(
    rgba: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    executable: Option<PathBuf>,
    language: String,
) -> Result<Outcome, String> {
    let Some(executable) = executable else {
        return Err("No tesseract executable is configured.".to_string());
    };
    let Some(path) = write_temp_png(&rgba, width, height) else {
        return Err("Could not write a temporary image for tesseract.".to_string());
    };
    let text = run_tesseract(&executable, &path, &language);
    let _ = std::fs::remove_file(&path);
    let text = text?;

    let lines: Vec<LineInfo> = text
        .lines()
        .map(|line| LineInfo { text: line.to_string(), words: Vec::new() })
        .collect();
    Ok(Outcome {
        text,
        lines,
        language: if language.trim().is_empty() { "default".to_string() } else { language },
        engine: format!("Tesseract ({})", file_name(&executable)),
        bitmap_width: width,
        bitmap_height: height,
    })
}

fn write_temp_png(rgba: &[u8], width: u32, height: u32) -> Option<PathBuf> {
    let buffer = image::RgbaImage::from_raw(width, height, rgba.to_vec())?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let path = std::env::temp_dir().join(format!("tooljar-ocr-{}-{stamp}.png", std::process::id()));
    image::DynamicImage::ImageRgba8(buffer).save(&path).ok()?;
    Some(path)
}

fn run_tesseract(executable: &Path, image: &Path, language: &str) -> Result<String, String> {
    let mut command = Command::new(executable);
    command.arg(image).arg("stdout");
    if !language.trim().is_empty() {
        command.arg("-l").arg(language.trim());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().map_err(|e| format!("Could not run tesseract: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("tesseract exited with {}", output.status)
        } else {
            stderr
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Look for a tesseract executable next to the app and in PATH.
fn detect_tesseract() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("tesseract.exe"));
            candidates.push(dir.join("tesseract"));
            candidates.push(dir.join("tesseract").join("tesseract.exe"));
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            candidates.push(dir.join("tesseract.exe"));
            candidates.push(dir.join("tesseract"));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// Tags probed when the WinRT language list cannot be read.
const CANDIDATE_LANGUAGES: &[(&str, &str)] = &[
    ("af-ZA", "Afrikaans"),
    ("ar-AE", "Arabic (UAE)"),
    ("ar-EG", "Arabic (Egypt)"),
    ("ar-SA", "Arabic (Saudi Arabia)"),
    ("bg-BG", "Bulgarian"),
    ("ca-ES", "Catalan"),
    ("cs-CZ", "Czech"),
    ("da-DK", "Danish"),
    ("de-DE", "German"),
    ("el-GR", "Greek"),
    ("en-GB", "English (United Kingdom)"),
    ("en-US", "English (United States)"),
    ("es-ES", "Spanish"),
    ("es-MX", "Spanish (Mexico)"),
    ("et-EE", "Estonian"),
    ("fa-IR", "Persian"),
    ("fi-FI", "Finnish"),
    ("fr-FR", "French"),
    ("he-IL", "Hebrew"),
    ("hi-IN", "Hindi"),
    ("hr-HR", "Croatian"),
    ("hu-HU", "Hungarian"),
    ("id-ID", "Indonesian"),
    ("it-IT", "Italian"),
    ("ja-JP", "Japanese"),
    ("ko-KR", "Korean"),
    ("lt-LT", "Lithuanian"),
    ("lv-LV", "Latvian"),
    ("ms-MY", "Malay"),
    ("nb-NO", "Norwegian"),
    ("nl-NL", "Dutch"),
    ("pl-PL", "Polish"),
    ("pt-BR", "Portuguese (Brazil)"),
    ("pt-PT", "Portuguese (Portugal)"),
    ("ro-RO", "Romanian"),
    ("ru-RU", "Russian"),
    ("sk-SK", "Slovak"),
    ("sl-SI", "Slovenian"),
    ("sr-Cyrl-RS", "Serbian (Cyrillic)"),
    ("sr-Latn-RS", "Serbian (Latin)"),
    ("sv-SE", "Swedish"),
    ("th-TH", "Thai"),
    ("tr-TR", "Turkish"),
    ("uk-UA", "Ukrainian"),
    ("vi-VN", "Vietnamese"),
    ("zh-Hans-CN", "Chinese (Simplified)"),
    ("zh-Hant-TW", "Chinese (Traditional)"),
];

#[cfg(windows)]
mod win {
    use super::{LineInfo, WordBox};

    use std::ffi::c_void;
    use std::ptr::null_mut;

    use windows::core::{HSTRING, Interface, HRESULT};
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::{OcrEngine, OcrLine, OcrWord};
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    /// Result of a WinRT recognition run.
    pub struct Recognition {
        pub text: String,
        pub lines: Vec<LineInfo>,
        pub language: String,
    }

    /// Keeps the thread's COM apartment alive for the duration of a call.
    struct Apartment(bool);

    impl Apartment {
        fn new() -> Self {
            // SAFETY: initialising COM for the current thread is always allowed.
            Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: paired with the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
            }
        }
    }

    #[repr(C)]
    struct RawUnknownVtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_iids: usize,
        get_runtime_class_name: usize,
        get_trust_level: usize,
    }

    #[repr(C)]
    struct RawVectorViewVtbl {
        base: RawUnknownVtbl,
        get_at: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
        size: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
        index_of: usize,
        get_many: usize,
    }

    #[repr(C)]
    struct RawEngineStaticsVtbl {
        base: RawUnknownVtbl,
        max_image_dimension: usize,
        available_recognizer_languages: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        is_language_supported: usize,
        try_create_from_language: usize,
        try_create_from_user_profile_languages: usize,
    }

    #[repr(C)]
    struct RawOcrResultVtbl {
        base: RawUnknownVtbl,
        lines: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        text_angle: usize,
        text: usize,
    }

    #[repr(C)]
    struct RawOcrLineVtbl {
        base: RawUnknownVtbl,
        words: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
        text: usize,
    }

    /// # Safety
    /// `object` must point at a live WinRT interface whose vtable starts with `T`.
    unsafe fn vtable<'a, T>(object: *mut c_void) -> &'a T {
        let table = *(object as *const *const T);
        &*table
    }

    /// # Safety
    /// `object` must be an owned interface pointer.
    unsafe fn release(object: *mut c_void) {
        let table: &RawUnknownVtbl = vtable(object);
        (table.release)(object);
    }

    /// Read every element of an `IVectorView<T>` through its raw vtable.
    ///
    /// # Safety
    /// `view` must be an owned `IVectorView` pointer.
    unsafe fn collect<T: Interface>(view: *mut c_void, limit: u32) -> Vec<T> {
        let table: &RawVectorViewVtbl = vtable(view);
        let mut out = Vec::new();
        let mut len = 0u32;
        if (table.size)(view, &mut len).is_err() {
            release(view);
            return out;
        }
        let len = len.min(limit);
        for index in 0..len {
            let mut item: *mut c_void = null_mut();
            if (table.get_at)(view, index, &mut item).is_ok() && !item.is_null() {
                out.push(T::from_raw(item));
            }
        }
        release(view);
        out
    }

    fn describe(language: &Language) -> (String, String) {
        let tag = language.LanguageTag().map(|h| h.to_string_lossy()).unwrap_or_default();
        let display = language.DisplayName().map(|h| h.to_string_lossy()).unwrap_or_default();
        (tag, display)
    }

    /// Every recogniser language installed on this machine.
    pub fn available_languages() -> Result<Vec<super::LangInfo>, String> {
        let _apartment = Apartment::new();

        // `OcrEngine::AvailableRecognizerLanguages` needs the Foundation_Collections
        // feature of the windows crate, which this build does not enable, so the
        // method is called through the raw vtable of IOcrEngineStatics.
        let view = unsafe {
            OcrEngine::IOcrEngineStatics(|statics| {
                let table: &RawEngineStaticsVtbl = vtable(statics.as_raw());
                let mut view: *mut c_void = null_mut();
                (table.available_recognizer_languages)(statics.as_raw(), &mut view).ok()?;
                Ok(view)
            })
        };

        let mut out: Vec<super::LangInfo> = Vec::new();
        if let Ok(view) = view {
            if !view.is_null() {
                let languages: Vec<Language> = unsafe { collect(view, 512) };
                for language in languages.iter() {
                    let (tag, display) = describe(language);
                    if tag.is_empty() {
                        continue;
                    }
                    let display = if display.is_empty() { tag.clone() } else { display };
                    out.push(super::LangInfo { tag, display });
                }
            }
        }

        if out.is_empty() {
            // Fall back to probing the well known tags one by one.
            for (tag, name) in super::CANDIDATE_LANGUAGES.iter() {
                let Ok(language) = Language::CreateLanguage(&HSTRING::from(*tag)) else {
                    continue;
                };
                if let Ok(true) = OcrEngine::IsLanguageSupported(&language) {
                    out.push(super::LangInfo { tag: tag.to_string(), display: name.to_string() });
                }
            }
        }

        out.sort_by(|a, b| a.tag.cmp(&b.tag));
        out.dedup_by(|a, b| a.tag == b.tag);
        out.sort_by(|a, b| a.display.to_lowercase().cmp(&b.display.to_lowercase()));
        Ok(out)
    }

    /// Largest image side the engine accepts, or 0 when it cannot be read.
    pub fn max_dimension() -> u32 {
        let _apartment = Apartment::new();
        OcrEngine::MaxImageDimension().unwrap_or(0)
    }

    /// Run the Windows OCR engine over an RGBA buffer.
    pub fn recognise(rgba: &[u8], width: u32, height: u32, language: Option<&str>) -> Result<Recognition, String> {
        if width == 0 || height == 0 || rgba.len() < (width as usize) * (height as usize) * 4 {
            return Err("The image buffer is incomplete.".to_string());
        }
        let _apartment = Apartment::new();

        // Flatten transparency onto white and convert to BGRA8.
        let mut bgra: Vec<u8> = Vec::with_capacity(rgba.len());
        for pixel in rgba.chunks_exact(4) {
            let alpha = pixel[3] as u32;
            let blend = |value: u8| ((value as u32 * alpha + 255 * (255 - alpha)) / 255) as u8;
            bgra.push(blend(pixel[2]));
            bgra.push(blend(pixel[1]));
            bgra.push(blend(pixel[0]));
            bgra.push(255);
        }

        let writer = DataWriter::new().map_err(|e| e.to_string())?;
        writer.WriteBytes(&bgra).map_err(|e| e.to_string())?;
        let buffer = writer.DetachBuffer().map_err(|e| e.to_string())?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, width as i32, height as i32)
            .map_err(|e| e.to_string())?;

        let (engine, language_tag) = match language {
            Some(tag) => {
                let language = Language::CreateLanguage(&HSTRING::from(tag)).map_err(|e| e.to_string())?;
                let engine = OcrEngine::TryCreateFromLanguage(&language)
                    .map_err(|_| format!("The OCR language pack for {tag} is not installed."))?;
                (engine, tag.to_string())
            }
            None => {
                let engine = OcrEngine::TryCreateFromUserProfileLanguages()
                    .map_err(|_| "No OCR language pack matching your profile languages is installed.".to_string())?;
                let tag = engine
                    .RecognizerLanguage()
                    .map(|l| l.LanguageTag().map(|h| h.to_string_lossy()).unwrap_or_default())
                    .unwrap_or_default();
                (engine, tag)
            }
        };

        let result = engine.RecognizeAsync(&bitmap).map_err(|e| e.to_string())?.get().map_err(|e| e.to_string())?;
        let text = result.Text().map(|h| h.to_string_lossy()).unwrap_or_default();

        let mut lines: Vec<LineInfo> = Vec::new();
        // SAFETY: `result` is a live OcrResult; its vtable follows IOcrResult.
        unsafe {
            let table: &RawOcrResultVtbl = vtable(result.as_raw());
            let mut view: *mut c_void = null_mut();
            if (table.lines)(result.as_raw(), &mut view).is_ok() && !view.is_null() {
                let items: Vec<OcrLine> = collect(view, 8192);
                for line in items.iter() {
                    let line_text = line.Text().map(|h| h.to_string_lossy()).unwrap_or_default();
                    let mut words: Vec<WordBox> = Vec::new();
                    let line_table: &RawOcrLineVtbl = vtable(line.as_raw());
                    let mut word_view: *mut c_void = null_mut();
                    if (line_table.words)(line.as_raw(), &mut word_view).is_ok() && !word_view.is_null() {
                        let items: Vec<OcrWord> = collect(word_view, 8192);
                        for word in items.iter() {
                            let word_text = word.Text().map(|h| h.to_string_lossy()).unwrap_or_default();
                            if let Ok(rect) = word.BoundingRect() {
                                words.push(WordBox {
                                    text: word_text,
                                    x: rect.X,
                                    y: rect.Y,
                                    w: rect.Width,
                                    h: rect.Height,
                                });
                            }
                        }
                    }
                    // Fall back to the joined words when the engine reports no line text.
                    let text = if line_text.is_empty() {
                        words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ")
                    } else {
                        line_text
                    };
                    lines.push(LineInfo { text, words });
                }
            }
        }

        let text = if lines.is_empty() {
            text
        } else {
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
        };

        Ok(Recognition { text, lines, language: language_tag })
    }
}

#[cfg(not(windows))]
mod win {
    use super::{LangInfo, LineInfo};

    /// Result of a recognition run, mirroring the Windows implementation.
    pub struct Recognition {
        pub text: String,
        pub lines: Vec<LineInfo>,
        pub language: String,
    }

    pub fn available_languages() -> Result<Vec<LangInfo>, String> {
        Err("The Windows OCR engine is only available on Windows.".to_string())
    }

    pub fn max_dimension() -> u32 {
        0
    }

    pub fn recognise(_rgba: &[u8], _width: u32, _height: u32, _language: Option<&str>) -> Result<Recognition, String> {
        Err("The Windows OCR engine is only available on Windows.".to_string())
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(OcrTool::default()));
}
