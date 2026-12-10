//! Color Picker tool.
//!
//! Reads the pixel under the mouse cursor with the Windows GDI, shows a live
//! swatch with a magnified view and converts the captured colour to HEX, RGB,
//! HSL, CMYK and HSV. Also offers a contrast checker and colour harmonies.

use egui::{Align, Color32, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::icons;
use crate::registry::Registry;
use crate::theme::{self, font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

/// Size of the magnifier grid, in screen pixels.
const ZOOM: i32 = 9;
const PALETTE_LIMIT: usize = 24;
/// Clicks are ignored for a moment after the mode starts so the click that
/// started it does not capture immediately.
const ARM_DELAY: Duration = Duration::from_millis(400);

static HOOK_CLICK: AtomicBool = AtomicBool::new(false);
static HOOK_STOP: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn cursor_pos() -> Option<(i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut point = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut point).ok()? };
    Some((point.x, point.y))
}

#[cfg(not(windows))]
fn cursor_pos() -> Option<(i32, i32)> {
    None
}

#[cfg(windows)]
fn pixel_at(x: i32, y: i32) -> Option<Color32> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    unsafe {
        let hdc = GetDC(HWND::default());
        if hdc.is_invalid() {
            return None;
        }
        let color = GetPixel(hdc, x, y);
        ReleaseDC(HWND::default(), hdc);
        // 0xffffffff is CLR_INVALID.
        if color.0 == u32::MAX {
            return None;
        }
        Some(Color32::from_rgb(
            (color.0 & 0xff) as u8,
            ((color.0 >> 8) & 0xff) as u8,
            ((color.0 >> 16) & 0xff) as u8,
        ))
    }
}

#[cfg(not(windows))]
fn pixel_at(_x: i32, _y: i32) -> Option<Color32> {
    None
}

/// Install a low level mouse hook that reports the next left click, so the
/// user can click on any window, not only on the ToolJar window.
#[cfg(windows)]
fn start_click_hook() {
    HOOK_CLICK.store(false, Ordering::Relaxed);
    HOOK_STOP.store(false, Ordering::Relaxed);
    std::thread::spawn(|| unsafe {
        use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, PeekMessageW, SetWindowsHookExW, TranslateMessage,
            UnhookWindowsHookEx, HHOOK, HOOKPROC, MSG, PM_REMOVE, WH_MOUSE_LL, WM_LBUTTONDOWN,
        };

        unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if code >= 0 && wparam.0 as u32 == WM_LBUTTONDOWN {
                HOOK_CLICK.store(true, Ordering::Relaxed);
            }
            CallNextHookEx(HHOOK(core::ptr::null_mut()), code, wparam, lparam)
        }

        let callback: HOOKPROC = Some(mouse_proc);
        let module = HINSTANCE(core::ptr::null_mut());
        let hook = SetWindowsHookExW(WH_MOUSE_LL, callback, module, 0);
        if let Ok(hook) = hook {
            let mut message = MSG::default();
            while !HOOK_STOP.load(Ordering::Relaxed) {
                while PeekMessageW(&mut message, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            let _ = UnhookWindowsHookEx(hook);
        }
    });
}

#[cfg(windows)]
fn stop_click_hook() {
    HOOK_STOP.store(true, Ordering::Relaxed);
}

#[cfg(not(windows))]
fn start_click_hook() {}

#[cfg(not(windows))]
fn stop_click_hook() {}

fn hue_of(r: f32, g: f32, b: f32, max: f32, delta: f32) -> f32 {
    if delta <= 0.0 {
        return 0.0;
    }
    let raw = if (max - r).abs() < f32::EPSILON {
        (g - b) / delta
    } else if (max - g).abs() < f32::EPSILON {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    (raw * 60.0 % 360.0 + 360.0) % 360.0
}

/// Hue, saturation and lightness. Hue in degrees, the rest in percent.
fn to_hsl(color: Color32) -> (f32, f32, f32) {
    let r = color.r() as f32 / 255.0;
    let g = color.g() as f32 / 255.0;
    let b = color.b() as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    if delta <= 0.0 {
        return (0.0, 0.0, lightness * 100.0);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs()).max(f32::EPSILON);
    (
        hue_of(r, g, b, max, delta),
        saturation * 100.0,
        lightness * 100.0,
    )
}

/// Hue, saturation and value. Hue in degrees, the rest in percent.
fn to_hsv(color: Color32) -> (f32, f32, f32) {
    let r = color.r() as f32 / 255.0;
    let g = color.g() as f32 / 255.0;
    let b = color.b() as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let saturation = if max <= 0.0 { 0.0 } else { delta / max };
    (hue_of(r, g, b, max, delta), saturation * 100.0, max * 100.0)
}

/// Cyan, magenta, yellow and key, all in percent.
fn to_cmyk(color: Color32) -> (f32, f32, f32, f32) {
    let r = color.r() as f32 / 255.0;
    let g = color.g() as f32 / 255.0;
    let b = color.b() as f32 / 255.0;
    let key = 1.0 - r.max(g).max(b);
    if key >= 1.0 {
        return (0.0, 0.0, 0.0, 100.0);
    }
    let scale = 1.0 - key;
    (
        (1.0 - r - key) / scale * 100.0,
        (1.0 - g - key) / scale * 100.0,
        (1.0 - b - key) / scale * 100.0,
        key * 100.0,
    )
}

fn from_hsl(hue: f32, saturation: f32, lightness: f32) -> Color32 {
    let h = ((hue % 360.0) + 360.0) % 360.0 / 360.0;
    let s = (saturation / 100.0).clamp(0.0, 1.0);
    let l = (lightness / 100.0).clamp(0.0, 1.0);
    if s <= 0.0 {
        let value = (l * 255.0).round().clamp(0.0, 255.0) as u8;
        return Color32::from_rgb(value, value, value);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let channel = |t: f32| -> u8 {
        let mut t = t;
        if t < 0.0 {
            t += 1.0;
        } else if t > 1.0 {
            t -= 1.0;
        }
        let value = if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        };
        (value * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(channel(h + 1.0 / 3.0), channel(h), channel(h - 1.0 / 3.0))
}

fn parse_hex(text: &str) -> Option<Color32> {
    let trimmed = text.trim().trim_start_matches('#');
    let expanded: String = if trimmed.len() == 3 {
        trimmed.chars().flat_map(|c| [c, c]).collect()
    } else {
        trimmed.to_string()
    };
    if expanded.len() != 6 || !expanded.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(&expanded, 16).ok()?;
    Some(Color32::from_rgb(
        (value >> 16) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

fn hex_of(color: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

fn linear(channel: u8) -> f32 {
    let value = channel as f32 / 255.0;
    if value <= 0.03928 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance as defined by WCAG 2.
fn relative_luminance(color: Color32) -> f32 {
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let first = relative_luminance(a);
    let second = relative_luminance(b);
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

pub struct ColorPicker {
    color: Color32,
    rgb: [u8; 3],
    hex_input: String,
    picking: bool,
    pick_started: Option<Instant>,
    hover: Option<Color32>,
    cursor: (i32, i32),
    grid: Vec<Color32>,
    palette: Vec<Color32>,
    note: Option<String>,
    confirm_clear: ui::Confirm,
}

impl Default for ColorPicker {
    fn default() -> Self {
        Self {
            color: Color32::from_rgb(79, 140, 255),
            rgb: [79, 140, 255],
            hex_input: "#4f8cff".to_string(),
            picking: false,
            pick_started: None,
            hover: None,
            cursor: (0, 0),
            grid: Vec::new(),
            palette: Vec::new(),
            note: None,
            confirm_clear: ui::Confirm::new(
                "Clear palette",
                "Remove every saved colour from the palette?",
            )
            .with_yes("Clear"),
        }
    }
}

impl ColorPicker {
    fn set_color(&mut self, color: Color32) {
        self.color = color;
        self.rgb = [color.r(), color.g(), color.b()];
        self.hex_input = hex_of(color);
    }

    fn remember(&mut self, color: Color32) {
        if self.palette.iter().any(|saved| *saved == color) {
            return;
        }
        self.palette.insert(0, color);
        self.palette.truncate(PALETTE_LIMIT);
    }

    fn read_grid(&mut self, x: i32, y: i32) {
        let half = ZOOM / 2;
        self.grid.clear();
        for row in 0..ZOOM {
            for column in 0..ZOOM {
                let color = pixel_at(x + column - half, y + row - half).unwrap_or(Color32::BLACK);
                self.grid.push(color);
            }
        }
    }

    fn start_picking(&mut self) {
        self.picking = true;
        self.pick_started = Some(Instant::now());
        self.note = None;
        HOOK_CLICK.store(false, Ordering::Relaxed);
        start_click_hook();
    }

    fn stop_picking(&mut self) {
        self.picking = false;
        self.pick_started = None;
        self.hover = None;
        self.grid.clear();
        stop_click_hook();
    }

    /// Poll the cursor and react to the capture click.
    fn update_picking(&mut self, ctx: &mut ToolCtx) {
        if let Some((x, y)) = cursor_pos() {
            self.cursor = (x, y);
            self.hover = pixel_at(x, y);
            self.read_grid(x, y);
        } else if self.note.is_none() {
            self.note = Some("The cursor position is not available on this platform.".to_string());
        }

        let armed = self
            .pick_started
            .map(|start| start.elapsed() >= ARM_DELAY)
            .unwrap_or(false);
        let egui_click = ctx.egui.input(|input| input.pointer.any_pressed());
        let hook_click = HOOK_CLICK.swap(false, Ordering::Relaxed);
        let escape = ctx.egui.input(|input| input.key_pressed(egui::Key::Escape));

        if armed && (hook_click || egui_click) {
            if let Some(color) = self.hover {
                self.set_color(color);
                self.remember(color);
                ctx.toasts.success(format!("Captured {}", hex_of(color)));
            }
            self.stop_picking();
        } else if escape {
            self.stop_picking();
        }
        ctx.egui.request_repaint();
    }

    fn swatch(ui: &mut Ui, rect: Rect, color: Color32) {
        let p = palette();
        ui.painter().rect_filled(rect, theme::rounding(6), color);
        ui.painter()
            .rect_stroke(rect, theme::rounding(6), Stroke::new(1.0_f32, p.border));
    }

    fn value_row(ui: &mut Ui, label: &str, value: &str) {
        let p = palette();
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(p.muted));
            ui.add_space(6.0);
            ui.label(RichText::new(value).font(theme::mono(12.0)).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui::copy_button(ui, value);
            });
        });
    }

    fn pick_card(&mut self, ui: &mut Ui, _ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Pick from screen");
            ui.add_space(4.0);
            ui.label(
                RichText::new("Move the cursor over any window, the colour under the cursor is shown live. Click to capture it.")
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(8.0);

            if self.picking {
                ui.horizontal(|ui| {
                    icons::show(ui, "pipette", 16.0, p.accent);
                    ui.label(
                        RichText::new("Picking: click anywhere to capture, Escape cancels")
                            .color(p.text),
                    );
                });
                ui.add_space(6.0);
                let shown = self.hover.unwrap_or(self.color);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
                    Self::swatch(ui, rect, shown);
                    ui.add_space(8.0);
                    let side = 144.0;
                    let (grid_rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                    if !self.grid.is_empty() {
                        let cell = side / ZOOM as f32;
                        for row in 0..ZOOM {
                            for column in 0..ZOOM {
                                let index = (row * ZOOM + column) as usize;
                                let color = self.grid.get(index).copied().unwrap_or(Color32::BLACK);
                                let min = Pos2::new(
                                    grid_rect.left() + column as f32 * cell,
                                    grid_rect.top() + row as f32 * cell,
                                );
                                let cell_rect = Rect::from_min_size(min, Vec2::splat(cell));
                                ui.painter()
                                    .rect_filled(cell_rect, theme::rounding(0), color);
                                if row == ZOOM / 2 && column == ZOOM / 2 {
                                    ui.painter().rect_stroke(
                                        cell_rect,
                                        theme::rounding(0),
                                        Stroke::new(2.0_f32, p.text),
                                    );
                                }
                            }
                        }
                    }
                    ui.painter().rect_stroke(
                        grid_rect,
                        theme::rounding(4),
                        Stroke::new(1.0_f32, p.border),
                    );
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("Cursor: {}, {}", self.cursor.0, self.cursor.1))
                                .font(theme::mono(12.0))
                                .color(p.muted),
                        );
                        ui.label(
                            RichText::new(hex_of(shown))
                                .font(theme::mono(14.0))
                                .color(p.text),
                        );
                        if ui::secondary_button(ui, "Cancel").clicked() {
                            self.stop_picking();
                        }
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    if ui::primary_button_icon(ui, "pipette", "Pick from screen").clicked() {
                        if cursor_pos().is_some() {
                            self.start_picking();
                        } else {
                            self.note = Some("Screen picking needs the Windows API, which is not available here.".to_string());
                        }
                    }
                    if ui::secondary_button(ui, "Use hover colour").clicked() {
                        if let Some(color) = self.hover {
                            self.set_color(color);
                        }
                    }
                });
            }

            if let Some(note) = &self.note {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    icons::show(ui, "alert-triangle", 15.0, p.warning);
                    ui.label(RichText::new(note).color(p.warning));
                });
            }
        });
    }

    fn color_card(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Colour");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, 64.0), Sense::hover());
                Self::swatch(ui, rect, self.color);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("HEX")
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.hex_input)
                            .desired_width(140.0)
                            .font(theme::mono(13.0))
                            .hint_text("#rrggbb"),
                    );
                    if response.changed() {
                        if let Some(color) = parse_hex(&self.hex_input) {
                            self.color = color;
                            self.rgb = [color.r(), color.g(), color.b()];
                        }
                    }
                });
            });
            ui.add_space(6.0);
            ui::section_label(ui, "Manual entry");
            let mut rgb = self.rgb;
            let mut changed = false;
            for (index, name) in ["Red", "Green", "Blue"].iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(*name).color(p.muted));
                    if ui
                        .add(egui::Slider::new(&mut rgb[index], 0..=255))
                        .changed()
                    {
                        changed = true;
                    }
                });
            }
            if changed {
                self.set_color(Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui::secondary_button(ui, "Save to palette").clicked() {
                    self.remember(self.color);
                }
                if ui::secondary_button(ui, "Random").clicked() {
                    let random = Color32::from_rgb(
                        (self.color.r() as u16 * 7 % 256) as u8,
                        (self.color.g() as u16 * 13 % 256) as u8,
                        (self.color.b() as u16 * 29 % 256) as u8,
                    );
                    self.set_color(random);
                }
            });
        });
    }

    fn values_card(&mut self, ui: &mut Ui) {
        let p = palette();
        let color = self.color;
        let (hsl_h, hsl_s, hsl_l) = to_hsl(color);
        let (hsv_h, hsv_s, hsv_v) = to_hsv(color);
        let (cyan, magenta, yellow, key) = to_cmyk(color);
        ui::card(ui, |ui| {
            ui::card_title(ui, "Values");
            ui.add_space(6.0);
            Self::value_row(ui, "HEX", &hex_of(color));
            ui::soft_separator(ui);
            Self::value_row(
                ui,
                "RGB",
                &format!("rgb({}, {}, {})", color.r(), color.g(), color.b()),
            );
            ui::soft_separator(ui);
            Self::value_row(
                ui,
                "HSL",
                &format!("hsl({:.0}, {:.0}%, {:.0}%)", hsl_h, hsl_s, hsl_l),
            );
            ui::soft_separator(ui);
            Self::value_row(
                ui,
                "HSV",
                &format!("hsv({:.0}, {:.0}%, {:.0}%)", hsv_h, hsv_s, hsv_v),
            );
            ui::soft_separator(ui);
            Self::value_row(
                ui,
                "CMYK",
                &format!(
                    "cmyk({:.0}%, {:.0}%, {:.0}%, {:.0}%)",
                    cyan, magenta, yellow, key
                ),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Click the copy button to put a value on the clipboard.")
                    .font(font(12.0, "medium"))
                    .color(p.faint),
            );
        });
    }

    fn contrast_card(&mut self, ui: &mut Ui) {
        let p = palette();
        let color = self.color;
        ui::card(ui, |ui| {
            ui::card_title(ui, "Contrast");
            ui.add_space(6.0);
            for (name, background) in [
                ("Black text", Color32::BLACK),
                ("White text", Color32::WHITE),
            ] {
                let ratio = contrast_ratio(color, background);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(64.0, 26.0), Sense::hover());
                    ui.painter().rect_filled(rect, theme::rounding(6), color);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Aa",
                        theme::font(13.0, "semibold"),
                        background,
                    );
                    ui.add_space(6.0);
                    ui.label(RichText::new(name).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let level = if ratio >= 7.0 {
                            ("AAA", p.success)
                        } else if ratio >= 4.5 {
                            ("AA", p.success)
                        } else if ratio >= 3.0 {
                            ("AA large", p.warning)
                        } else {
                            ("Fail", p.danger)
                        };
                        ui::badge(ui, level.0, level.1);
                        ui.label(
                            RichText::new(format!("{ratio:.2}:1"))
                                .font(theme::mono(12.0))
                                .color(p.text),
                        );
                    });
                });
                ui.add_space(4.0);
            }
            ui.label(
                RichText::new("WCAG 2 contrast ratio of this colour against black and white text.")
                    .font(font(12.0, "medium"))
                    .color(p.faint),
            );
        });
    }

    fn harmony_card(&mut self, ui: &mut Ui) {
        let p = palette();
        let (hue, saturation, lightness) = to_hsl(self.color);
        let groups: [(&str, &[f32]); 3] = [
            ("Complementary", &[180.0]),
            ("Analogous", &[-30.0, 30.0]),
            ("Triadic", &[120.0, 240.0]),
        ];
        let mut picked: Option<Color32> = None;
        ui::card(ui, |ui| {
            ui::card_title(ui, "Harmony");
            ui.add_space(6.0);
            for (name, offsets) in groups {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).color(p.muted));
                    ui.add_space(6.0);
                    let (base, base_response) =
                        ui.allocate_exact_size(Vec2::new(34.0, 26.0), Sense::click());
                    let base_response =
                        base_response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    Self::swatch(ui, base, self.color);
                    if base_response.clicked() {
                        picked = Some(self.color);
                    }
                    base_response.on_hover_text(hex_of(self.color));
                    for offset in offsets.iter() {
                        let color = from_hsl(hue + offset, saturation, lightness);
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(34.0, 26.0), Sense::click());
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        Self::swatch(ui, rect, color);
                        if response.clicked() {
                            picked = Some(color);
                        }
                        response.on_hover_text(hex_of(color));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(first) = offsets.first() {
                            ui.label(
                                RichText::new(hex_of(from_hsl(hue + first, saturation, lightness)))
                                    .font(theme::mono(12.0))
                                    .color(p.faint),
                            );
                        }
                    });
                });
                ui.add_space(2.0);
            }
        });
        if let Some(color) = picked {
            self.set_color(color);
        }
    }

    fn palette_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Saved palette");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() && !self.palette.is_empty() {
                        if ctx.config.confirm_destructive {
                            self.confirm_clear.open = true;
                        } else {
                            self.palette.clear();
                        }
                    }
                    if ui::secondary_button(ui, "Add current").clicked() {
                        self.remember(self.color);
                    }
                });
            });
            ui.add_space(6.0);
            if self.palette.is_empty() {
                ui.label(
                    RichText::new("Captured colours are stored here for this session.")
                        .color(p.muted),
                );
                return;
            }
            let mut chosen: Option<Color32> = None;
            let mut remove: Option<usize> = None;
            ui.horizontal_wrapped(|ui| {
                for (index, color) in self.palette.iter().enumerate() {
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::new(34.0, 26.0), Sense::click());
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    Self::swatch(ui, rect, *color);
                    if response.clicked() {
                        chosen = Some(*color);
                    }
                    if response.secondary_clicked() {
                        remove = Some(index);
                    }
                    response.on_hover_text(format!(
                        "{}\nClick to use, right click to remove",
                        hex_of(*color)
                    ));
                }
            });
            if let Some(color) = chosen {
                self.set_color(color);
            }
            if let Some(index) = remove {
                if index < self.palette.len() {
                    self.palette.remove(index);
                }
            }
        });
    }
}

impl Tool for ColorPicker {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "color-picker",
            "Color Picker",
            "Pick colours from the screen and convert formats",
            "pipette",
            Tab::More,
        )
        .with_keywords(&["color", "hex", "rgb", "hsl", "eyedropper"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if self.picking {
            self.update_picking(ctx);
        }

        let mut confirmed = false;
        self.confirm_clear.show(ctx.egui, || confirmed = true);
        if confirmed {
            self.palette.clear();
        }

        ui::scroll_area(ui, "color_picker", |ui| {
            let wide = ui.available_width() > 700.0;
            if wide {
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        self.pick_card(column, ctx);
                    }

                    1 => {
                        self.color_card(column);
                    }

                    _ => {}
                });
                ui.add_space(10.0);
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        self.values_card(column);
                    }

                    1 => {
                        self.contrast_card(column);
                    }

                    _ => {}
                });
            } else {
                self.pick_card(ui, ctx);
                self.color_card(ui);
                self.values_card(ui);
                self.contrast_card(ui);
            }
            ui.add_space(10.0);
            self.harmony_card(ui);
            ui.add_space(10.0);
            self.palette_card(ui, ctx);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ColorPicker::default()));
}
