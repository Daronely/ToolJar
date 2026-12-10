//! Screenshot tool.
//!
//! Captures the whole virtual screen, the primary monitor or a rectangle the
//! user drags inside the tool window, with an optional delay. Captures are
//! taken with the Windows GDI and can be saved, copied to the clipboard and
//! browsed in a small session gallery.

use egui::{Align, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::sync::Arc;
use std::time::Duration;

use crate::icons;
use crate::registry::Registry;
use crate::theme::{self, font, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const GALLERY_LIMIT: usize = 6;
/// Upper bound for preview and thumbnail textures.
const MAX_TEXTURE_SIDE: u32 = 1024;
const THUMB_SIDE: u32 = 220;

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    FullScreen,
    PrimaryMonitor,
    Region,
    Delayed,
}

impl CaptureMode {
    const ALL: [CaptureMode; 4] = [
        CaptureMode::FullScreen,
        CaptureMode::PrimaryMonitor,
        CaptureMode::Region,
        CaptureMode::Delayed,
    ];

    fn title(self) -> &'static str {
        match self {
            CaptureMode::FullScreen => "Full screen",
            CaptureMode::PrimaryMonitor => "Primary monitor",
            CaptureMode::Region => "Region",
            CaptureMode::Delayed => "Delayed",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            CaptureMode::FullScreen => "Every monitor of the desktop.",
            CaptureMode::PrimaryMonitor => "Only the monitor that holds the taskbar.",
            CaptureMode::Region => "Drag a rectangle below, it is mapped to screen coordinates.",
            CaptureMode::Delayed => "Full screen after a countdown, handy for menus and tooltips.",
        }
    }
}

/// A rectangle on the virtual desktop, in physical pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

struct Shot {
    image: Arc<image::RgbaImage>,
    label: String,
    texture: egui::TextureHandle,
    thumb: egui::TextureHandle,
}

pub struct ScreenshotTool {
    mode: CaptureMode,
    delay: u32,
    /// Selected rectangle, relative to the drag area.
    selection: Option<Rect>,
    drag_start: Option<Pos2>,
    capture_job: Job<Result<image::RgbaImage, String>>,
    save_job: Job<Result<String, String>>,
    copy_job: Job<Result<String, String>>,
    gallery: Vec<Shot>,
    selected: usize,
    counter: u64,
    error: Option<String>,
    confirm_clear: ui::Confirm,
}

impl Default for ScreenshotTool {
    fn default() -> Self {
        Self {
            mode: CaptureMode::FullScreen,
            delay: 3,
            selection: None,
            drag_start: None,
            capture_job: Job::default(),
            save_job: Job::default(),
            copy_job: Job::default(),
            gallery: Vec::new(),
            selected: 0,
            counter: 0,
            error: None,
            confirm_clear: ui::Confirm::new(
                "Clear gallery",
                "Remove every capture from this session?",
            )
            .with_yes("Clear"),
        }
    }
}

#[cfg(windows)]
pub(crate) fn virtual_screen() -> Option<ScreenRect> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            None
        } else {
            Some(ScreenRect {
                x,
                y,
                width,
                height,
            })
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn virtual_screen() -> Option<ScreenRect> {
    None
}

#[cfg(windows)]
pub(crate) fn primary_screen() -> Option<ScreenRect> {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        if width <= 0 || height <= 0 {
            None
        } else {
            Some(ScreenRect {
                x: 0,
                y: 0,
                width,
                height,
            })
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn primary_screen() -> Option<ScreenRect> {
    None
}

#[cfg(windows)]
pub(crate) fn capture(region: ScreenRect) -> Result<image::RgbaImage, String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
        ROP_CODE, SRCCOPY,
    };

    if region.width <= 0 || region.height <= 0 {
        return Err("The capture area is empty.".to_string());
    }

    unsafe {
        let screen = GetDC(HWND::default());
        if screen.is_invalid() {
            return Err("Could not open the screen device context.".to_string());
        }
        let memory = CreateCompatibleDC(screen);
        if memory.is_invalid() {
            ReleaseDC(HWND::default(), screen);
            return Err("Could not create a memory device context.".to_string());
        }
        let bitmap = CreateCompatibleBitmap(screen, region.width, region.height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory);
            ReleaseDC(HWND::default(), screen);
            return Err("Could not create the capture bitmap.".to_string());
        }

        let previous = SelectObject(memory, bitmap);
        let blit = BitBlt(
            memory,
            0,
            0,
            region.width,
            region.height,
            screen,
            region.x,
            region.y,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        );

        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize =
            std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = region.width;
        info.bmiHeader.biHeight = -region.height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;

        let mut buffer = vec![0u8; region.width as usize * region.height as usize * 4];
        let lines = GetDIBits(
            memory,
            bitmap,
            0,
            region.height as u32,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            &mut info,
            DIB_RGB_COLORS,
        );

        SelectObject(memory, previous);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(memory);
        ReleaseDC(HWND::default(), screen);

        if let Err(error) = blit {
            return Err(format!("The screen could not be copied: {error}"));
        }
        if lines == 0 {
            return Err("The capture bitmap could not be read.".to_string());
        }

        for pixel in buffer.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        image::RgbaImage::from_raw(region.width as u32, region.height as u32, buffer)
            .ok_or_else(|| "The captured pixels could not be converted.".to_string())
    }
}

#[cfg(not(windows))]
pub(crate) fn capture(_region: ScreenRect) -> Result<image::RgbaImage, String> {
    Err("Screen capture is only available on Windows.".to_string())
}

/// Map a point of the window to a physical screen position.
fn to_screen(ctx: &egui::Context, local: Pos2) -> Option<(i32, i32)> {
    let inner = ctx.input(|input| input.viewport().inner_rect)?;
    let scale = ctx.pixels_per_point();
    Some((
        ((inner.min.x + local.x) * scale) as i32,
        ((inner.min.y + local.y) * scale) as i32,
    ))
}

/// Shrink an image so that no side exceeds `max_side`.
fn fit(image: &image::RgbaImage, max_side: u32) -> image::RgbaImage {
    let (width, height) = image.dimensions();
    if width <= max_side && height <= max_side {
        return image.clone();
    }
    let scale = max_side as f32 / width.max(height) as f32;
    let new_width = ((width as f32 * scale).round() as u32).max(1);
    let new_height = ((height as f32 * scale).round() as u32).max(1);
    image::imageops::resize(
        image,
        new_width,
        new_height,
        image::imageops::FilterType::Triangle,
    )
}

fn texture(ctx: &egui::Context, name: &str, image: &image::RgbaImage) -> egui::TextureHandle {
    let (width, height) = image.dimensions();
    let color =
        egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], image.as_raw());
    ctx.load_texture(name.to_string(), color, egui::TextureOptions::LINEAR)
}

impl ScreenshotTool {
    fn store(&mut self, image: image::RgbaImage, ctx: &mut ToolCtx) {
        let (width, height) = image.dimensions();
        let preview = fit(&image, MAX_TEXTURE_SIDE);
        let thumb = fit(&image, THUMB_SIDE);
        self.counter += 1;
        let label = format!(
            "{width} x {height}, {}",
            chrono::Local::now().format("%H:%M:%S")
        );
        let shot = Shot {
            texture: texture(
                ctx.egui,
                &format!("tooljar-shot-{}", self.counter),
                &preview,
            ),
            thumb: texture(ctx.egui, &format!("tooljar-thumb-{}", self.counter), &thumb),
            image: Arc::new(image),
            label,
        };
        self.gallery.insert(0, shot);
        self.gallery.truncate(GALLERY_LIMIT);
        self.selected = 0;
        self.error = None;
    }

    fn capture_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let mut request: Option<(ScreenRect, u32)> = None;
        ui::card(ui, |ui| {
            ui::card_title(ui, "Capture");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for mode in CaptureMode::ALL {
                    ui.selectable_value(&mut self.mode, mode, mode.title());
                }
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(self.mode.hint())
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(6.0);

            if self.mode == CaptureMode::Delayed {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Delay").color(p.muted));
                    for seconds in [1u32, 3, 5, 10] {
                        ui.selectable_value(&mut self.delay, seconds, format!("{seconds} s"));
                    }
                });
                ui.add_space(4.0);
            }

            let mut area_rect = Rect::NOTHING;
            if self.mode == CaptureMode::Region {
                let size = Vec2::new(ui.available_width().max(120.0), 190.0);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
                area_rect = rect;
                ui.painter()
                    .rect_filled(rect, theme::rounding(theme::radius()), p.input);
                ui.painter().rect_stroke(
                    rect,
                    theme::rounding(theme::radius()),
                    Stroke::new(1.0_f32, p.border),
                );
                if response.drag_started() {
                    self.drag_start = response.interact_pointer_pos();
                }
                if response.dragged() {
                    if let (Some(start), Some(current)) =
                        (self.drag_start, response.interact_pointer_pos())
                    {
                        let local =
                            Rect::from_two_pos(start, current).translate(-rect.min.to_vec2());
                        self.selection =
                            Some(local.intersect(Rect::from_min_size(Pos2::ZERO, rect.size())));
                    }
                }
                if let Some(selection) = self.selection {
                    let drawn =
                        Rect::from_min_size(rect.min + selection.min.to_vec2(), selection.size());
                    ui.painter().rect_filled(
                        drawn,
                        theme::rounding(4),
                        p.accent.gamma_multiply(0.18),
                    );
                    ui.painter().rect_stroke(
                        drawn,
                        theme::rounding(4),
                        Stroke::new(1.5_f32, p.accent),
                    );
                    let selection_size = selection.size();
                    ui.painter().text(
                        drawn.left_top() + Vec2::new(6.0, 6.0),
                        egui::Align2::LEFT_TOP,
                        format!("{:.0} x {:.0}", selection_size.x, selection_size.y),
                        theme::mono(11.0),
                        p.text,
                    );
                } else {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Drag here to select the area",
                        theme::font(13.0, "medium"),
                        p.faint,
                    );
                }
                ui.add_space(6.0);
            }

            ui.horizontal(|ui| {
                let busy = self.capture_job.is_running();
                let label = if busy { "Capturing..." } else { "Capture" };
                if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                    match self.mode {
                        CaptureMode::FullScreen => request = virtual_screen().map(|region| (region, 0)),
                        CaptureMode::PrimaryMonitor => request = primary_screen().map(|region| (region, 0)),
                        CaptureMode::Delayed => request = virtual_screen().map(|region| (region, self.delay)),
                        CaptureMode::Region => {
                            let selection = self.selection;
                            match selection {
                                Some(selection) => {
                                    let first = to_screen(ctx.egui, area_rect.min + selection.min.to_vec2());
                                    let second = to_screen(ctx.egui, area_rect.min + selection.max.to_vec2());
                                    match (first, second) {
                                        (Some(a), Some(b)) => {
                                            let region = ScreenRect {
                                                x: a.0.min(b.0),
                                                y: a.1.min(b.1),
                                                width: (a.0 - b.0).abs(),
                                                height: (a.1 - b.1).abs(),
                                            };
                                            if region.width < 2 || region.height < 2 {
                                                self.error = Some("The selected area is too small.".to_string());
                                            } else {
                                                request = Some((region, 0));
                                            }
                                        }
                                        _ => {
                                            self.error = Some("The window position is unknown, cannot map the selection.".to_string());
                                        }
                                    }
                                }
                                None => {
                                    self.error = Some("Drag a rectangle first.".to_string());
                                }
                            }
                        }
                    }
                    if request.is_none() && self.error.is_none() {
                        self.error = Some("Screen capture is only available on Windows.".to_string());
                    }
                }
                if self.capture_job.is_running() {
                    ui.add_space(6.0);
                    icons::show(ui, "timer", 15.0, p.muted);
                    ui.label(RichText::new("Working in the background").font(font(12.0, "medium")).color(p.muted));
                }
            });

            if let Some(error) = &self.error {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    icons::show(ui, "alert-circle", 15.0, p.danger);
                    ui.label(RichText::new(error).color(p.danger));
                });
            }
        });

        if let Some((region, delay)) = request {
            self.error = None;
            self.capture_job = Job::spawn(ctx.egui, move || {
                if delay > 0 {
                    std::thread::sleep(Duration::from_secs(delay as u64));
                }
                capture(region)
            });
        }
    }

    fn preview_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Preview");
            ui.add_space(6.0);
            let Some(shot) = self.gallery.get(self.selected) else {
                ui::empty_state(
                    ui,
                    "image",
                    "No capture yet",
                    "Take a capture to see it here.",
                );
                return;
            };
            let (width, height) = shot.image.dimensions();
            let max_width = ui.available_width().max(120.0);
            let scale = (max_width / width as f32)
                .min(360.0 / height as f32)
                .min(1.0);
            let size = Vec2::new(width as f32 * scale, height as f32 * scale);
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::from_texture(&shot.texture).fit_to_exact_size(size));
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(&shot.label)
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                let busy = self.save_job.is_running() || self.copy_job.is_running();
                if ui
                    .add_enabled(!busy, egui::Button::new("Save PNG"))
                    .clicked()
                {
                    let image = shot.image.clone();
                    self.save_job = Job::spawn(ctx.egui, move || {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("PNG image", &["png"])
                            .set_file_name("screenshot.png")
                            .save_file()
                        else {
                            return Ok(String::new());
                        };
                        image
                            .save_with_format(&path, image::ImageFormat::Png)
                            .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
                        Ok(format!("Saved {}", path.display()))
                    });
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("Save JPEG"))
                    .clicked()
                {
                    let image = shot.image.clone();
                    self.save_job = Job::spawn(ctx.egui, move || {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("JPEG image", &["jpg", "jpeg"])
                            .set_file_name("screenshot.jpg")
                            .save_file()
                        else {
                            return Ok(String::new());
                        };
                        image
                            .save_with_format(&path, image::ImageFormat::Jpeg)
                            .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
                        Ok(format!("Saved {}", path.display()))
                    });
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("Copy to clipboard"))
                    .clicked()
                {
                    let image = shot.image.clone();
                    self.copy_job = Job::spawn(ctx.egui, move || {
                        let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
                        let (width, height) = image.dimensions();
                        let data = arboard::ImageData {
                            width: width as usize,
                            height: height as usize,
                            bytes: std::borrow::Cow::Owned(image.as_raw().clone()),
                        };
                        clipboard.set_image(data).map_err(|e| e.to_string())?;
                        Ok("The capture is on the clipboard".to_string())
                    });
                }
            });
        });
    }

    fn gallery_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Session gallery");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() && !self.gallery.is_empty() {
                        if ctx.config.confirm_destructive {
                            self.confirm_clear.open = true;
                        } else {
                            self.gallery.clear();
                            self.selected = 0;
                        }
                    }
                });
            });
            ui.add_space(6.0);
            if self.gallery.is_empty() {
                ui.label(RichText::new("Captures of this session appear here.").color(p.muted));
                return;
            }
            let mut choose: Option<usize> = None;
            ui.horizontal_wrapped(|ui| {
                for (index, shot) in self.gallery.iter().enumerate() {
                    let selected = index == self.selected;
                    let response = ui.add(
                        egui::Image::from_texture(&shot.thumb)
                            .fit_to_exact_size(Vec2::new(120.0, 76.0))
                            .sense(Sense::click()),
                    );
                    if response.clicked() {
                        choose = Some(index);
                    }
                    if selected {
                        ui.painter().rect_stroke(
                            response.rect,
                            theme::rounding(4),
                            Stroke::new(2.0_f32, p.accent),
                        );
                    }
                    response.on_hover_text(shot.label.clone());
                }
            });
            if let Some(index) = choose {
                self.selected = index;
            }
        });
    }
}

impl Tool for ScreenshotTool {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "screenshot",
            "Screenshot",
            "Capture the screen or a region to an image",
            "camera",
            Tab::More,
        )
        .with_keywords(&["capture", "screen", "png", "snip"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if let Some(result) = self.capture_job.poll() {
            match result {
                Ok(image) => {
                    self.store(image, ctx);
                    ctx.toasts.success("Capture finished");
                }
                Err(error) => {
                    self.error = Some(error.clone());
                    ctx.toasts.error(error);
                }
            }
        }
        if let Some(result) = self.save_job.poll() {
            match result {
                Ok(message) => {
                    if !message.is_empty() {
                        ctx.toasts.success(message);
                    }
                }
                Err(error) => ctx.toasts.error(error),
            }
        }
        if let Some(result) = self.copy_job.poll() {
            match result {
                Ok(message) => ctx.toasts.success(message),
                Err(error) => ctx
                    .toasts
                    .error(format!("Could not copy the image: {error}")),
            }
        }

        let mut confirmed = false;
        self.confirm_clear.show(ctx.egui, || confirmed = true);
        if confirmed {
            self.gallery.clear();
            self.selected = 0;
        }

        ui::scroll_area(ui, "screenshot", |ui| {
            if ui.available_width() > 700.0 {
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        self.capture_card(column, ctx);
                    }

                    1 => {
                        self.preview_card(column, ctx);
                    }

                    _ => {}
                });
            } else {
                self.capture_card(ui, ctx);
                self.preview_card(ui, ctx);
            }
            ui.add_space(10.0);
            self.gallery_card(ui, ctx);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ScreenshotTool::default()));
}
