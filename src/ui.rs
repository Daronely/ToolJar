//! Shared UI building blocks.
//!
//! Tools should compose their screens from these helpers so the whole
//! application looks the same and follows the active theme.

use egui::{Align, Color32, Layout, Margin, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, TextEdit, Ui, Vec2};

use crate::icons;
use crate::theme::{self, mix, palette};

thread_local! {
    /// Minimum height the next card should take. Grids set this so every card
    /// in a row ends up the same height.
    static MIN_HEIGHT: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// Ask the cards drawn next to grow to `height` pixels.
pub fn set_min_height(height: f32) {
    MIN_HEIGHT.with(|cell| cell.set(height.max(0.0)));
}

fn min_height() -> f32 {
    MIN_HEIGHT.with(|cell| cell.get())
}

/// Rounded card container.
///
/// The card always fills the width it is given. Without that, a card in a grid
/// column shrinks to its content and the columns stop lining up.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette();
    let width = ui.available_width();
    let height = min_height();
    let response = egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(crate::theme::rounding(theme::radius()))
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_min_width((width - 28.0).max(40.0));
            if height > 0.0 {
                ui.set_min_height((height - 28.0).max(24.0));
            }
            add(ui)
        });
    response.inner
}

/// Card that returns the frame response, so callers can make it clickable.
pub fn card_response<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> Response {
    let p = palette();
    let width = ui.available_width();
    let height = min_height();
    egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(theme::rounding(theme::radius()))
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_min_width((width - 28.0).max(40.0));
            if height > 0.0 {
                ui.set_min_height((height - 28.0).max(24.0));
            }
            add(ui)
        })
        .response
}

/// Card without inner margin, useful for tables and lists.
pub fn card_flush<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette();
    let width = ui.available_width();
    egui::Frame::none()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(crate::theme::rounding(theme::radius()))
        .show(ui, |ui| {
            ui.set_min_width(width.max(40.0));
            add(ui)
        })
        .inner
}

/// Small uppercase label used to separate groups of settings.
pub fn section_label(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text.to_uppercase()).font(theme::font(11.0, "semibold")).color(palette().faint));
    ui.add_space(2.0);
}

/// Split the available width into `count` equal columns.
///
/// `add` is called once per column with the column index. Unlike
/// [`egui::Ui::columns`] the columns keep exactly the same width, never
/// overflow the content area and grow to the height of the tallest column, so
/// two panels side by side always look symmetrical.
pub fn split_columns(ui: &mut Ui, count: usize, mut add: impl FnMut(&mut Ui, usize)) {
    let gap = 10.0;
    let total = ui.available_width();
    let width = ((total - gap * (count as f32 - 1.0)) / count as f32).max(40.0);
    let key = ui.id().with("split_columns");
    let previous: f32 = ui.ctx().data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);

    let mut tallest = 0.0f32;
    let spacing = ui.spacing().item_spacing;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for index in 0..count {
            if index > 0 {
                ui.add_space(gap);
            }
            let used = ui
                .allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing = spacing;
                    set_min_height(previous);
                    add(ui, index);
                    set_min_height(0.0);
                    ui.min_rect().height()
                })
                .inner;
            tallest = tallest.max(used);
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(key, tallest));
}

/// Tool page header: title, description and an optional right side slot.
///
/// On narrow windows the buttons drop below the title instead of overlapping
/// it.
pub fn page_header(ui: &mut Ui, icon: &str, title: &str, description: &str, right: impl FnOnce(&mut Ui)) {
    let p = palette();
    let wide = ui.available_width() > 540.0;
    let draw_title = |ui: &mut Ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
        ui.painter().rect_filled(rect, crate::theme::rounding(theme::radius()), p.accent_softest());
        icons::paint_at(ui, rect.shrink(8.0), icon, p.accent);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.label(RichText::new(title).font(theme::font(18.0, "semibold")).color(p.text));
            ui.label(RichText::new(description).font(theme::font(12.0, "medium")).color(p.muted));
        });
    };
    if wide {
        ui.horizontal(|ui| {
            draw_title(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| right(ui));
        });
    } else {
        ui.horizontal(|ui| draw_title(ui));
        ui.add_space(6.0);
        ui.horizontal(|ui| right(ui));
    }
    ui.add_space(10.0);
}

/// Simple heading used inside cards.
pub fn card_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(theme::font(14.0, "semibold")).color(palette().text));
}

/// Accent filled button.
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    let p = palette();
    ui.add(
        egui::Button::new(RichText::new(label).color(p.on_accent))
            .fill(p.accent)
            .stroke(Stroke::NONE)
            .rounding(crate::theme::rounding(theme::radius())),
    )
}

/// Accent button with a leading icon.
pub fn primary_button_icon(ui: &mut Ui, icon: &str, label: &str) -> Response {
    let p = palette();
    let size = Vec2::new(ui.available_width().min(240.0).max(40.0), 28.0);
    let text = label.to_string();
    let id = egui::Id::new(("primary_btn", label));
    let (_, space) = ui.allocate_space(size);
    let resp = ui.interact(space, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let rect = resp.rect;
    let fill = if resp.is_pointer_button_down_on() {
        mix(p.accent, Color32::BLACK, 0.15)
    } else if resp.hovered() {
        mix(p.accent, Color32::WHITE, 0.08)
    } else {
        p.accent
    };
    ui.painter().rect_filled(rect, crate::theme::rounding(theme::radius()), fill);
    let mut x = rect.left() + 10.0;
    if !icon.is_empty() {
        let icon_rect = Rect::from_min_size(Pos2::new(x, rect.center().y - 8.0), Vec2::splat(16.0));
        icons::paint_at(ui, icon_rect, icon, p.on_accent);
        x += 22.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        theme::font(13.0, "semibold"),
        p.on_accent,
    );
    resp
}

/// Neutral button.
pub fn secondary_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(egui::Button::new(label).rounding(crate::theme::rounding(theme::radius())))
}

/// Destructive action button.
pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    let p = palette();
    ui.add(
        egui::Button::new(RichText::new(label).color(p.on_accent))
            .fill(p.danger)
            .stroke(Stroke::NONE)
            .rounding(crate::theme::rounding(theme::radius())),
    )
}

/// Square icon button with a tooltip.
pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    icon_button_colored(ui, icon, tooltip, None)
}

/// Square icon button that keeps a fixed icon colour, for example the gold
/// star of a favourite.
pub fn icon_button_colored(ui: &mut Ui, icon: &str, tooltip: &str, tint: Option<Color32>) -> Response {
    let p = palette();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    let active = resp.is_pointer_button_down_on();
    let bg = if active {
        p.accent_soft()
    } else if resp.hovered() {
        p.card_hover
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, crate::theme::rounding(theme::radius()), bg);
    }
    let color = tint.unwrap_or(if resp.hovered() { p.text } else { p.muted });
    icons::paint_at(ui, rect.shrink(6.0), icon, color);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Coloured pill with text.
pub fn badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let p = palette();
    let font = theme::font(11.0, "semibold");
    let galley = ui.painter().layout_no_wrap(text.to_string(), font.clone(), color);
    let size = Vec2::new(galley.size().x + 14.0, 18.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, crate::theme::rounding(9), mix(p.card, color, 0.18));
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, font, color);
    resp
}

/// Key/value line with the value right aligned.
pub fn kv_row(ui: &mut Ui, key: &str, value: &str) {
    let p = palette();
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).color(p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // A long value is cut with an ellipsis instead of pushing the row
            // out of the panel.
            ui.add(egui::Label::new(RichText::new(value).color(p.text)).truncate());
        });
    });
}

/// Monospace value row, handy for hashes and addresses.
pub fn kv_row_mono(ui: &mut Ui, key: &str, value: &str) {
    let p = palette();
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).color(p.muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(value).font(theme::mono(12.0)).color(p.text)).truncate());
        });
    });
}

/// Thin progress bar that fills the available width.
///
/// Use this in vertical layouts. Inside a horizontal row that holds more
/// widgets after the bar, use [`progress_bar_width`] instead, otherwise the
/// bar takes the whole remaining width and pushes the next widget out of the
/// panel.
pub fn progress_bar(ui: &mut Ui, fraction: f32, color: Color32) -> Response {
    let width = ui.available_width().max(30.0);
    progress_bar_width(ui, fraction, color, width)
}

/// Thin progress bar with an explicit width.
pub fn progress_bar_width(ui: &mut Ui, fraction: f32, color: Color32, width: f32) -> Response {
    let p = palette();
    let height = 6.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(24.0), height), Sense::hover());
    ui.painter().rect_filled(rect, crate::theme::rounding(3), p.input);
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let filled = Rect::from_min_size(rect.min, Vec2::new(rect.width() * f, height));
        ui.painter().rect_filled(filled, crate::theme::rounding(3), color);
    }
    resp
}

/// Line chart with a soft area fill. `max` fixes the vertical scale.
pub fn sparkline(ui: &mut Ui, values: &[f32], max: Option<f32>, color: Color32, height: f32) -> Response {
    let width = ui.available_width().max(40.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    if values.len() < 2 {
        return resp;
    }
    let peak = values.iter().copied().fold(0.0f32, f32::max);
    let max = max.unwrap_or(peak).max(peak).max(1e-6);
    let n = values.len();
    let pts: Vec<Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + rect.width() * (i as f32 / (n - 1) as f32);
            let y = rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0);
            Pos2::new(x, y)
        })
        .collect();

    let painter = ui.painter();
    let fill = color.gamma_multiply(0.16);
    for pair in pts.windows(2) {
        let quad = vec![
            pair[0],
            pair[1],
            Pos2::new(pair[1].x, rect.bottom()),
            Pos2::new(pair[0].x, rect.bottom()),
        ];
        painter.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
    }
    painter.add(Shape::line(pts, Stroke::new(1.6_f32, color)));
    resp
}

/// Toggle switch.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let p = palette();
    let size = Vec2::new(36.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = ui.ctx().animate_bool(resp.id, *on);
    let bg = mix(p.input, p.accent, t);
    ui.painter().rect_filled(rect, crate::theme::rounding(10), bg);
    ui.painter().rect_stroke(rect, crate::theme::rounding(10), Stroke::new(1.0_f32, p.border));
    let r = rect.height() / 2.0 - 3.0;
    let x = egui::lerp(rect.left() + r + 3.0..=rect.right() - r - 3.0, t);
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), r, Color32::WHITE);
    resp
}

/// Label + switch row.
pub fn switch_row(ui: &mut Ui, label: &str, description: &str, on: &mut bool) -> Response {
    let p = palette();
    ui
        .horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(label).color(p.text));
                if !description.is_empty() {
                    ui.label(RichText::new(description).font(theme::font(12.0, "medium")).color(p.muted));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, on))
                .inner
        })
        .inner
}

/// Search field with a magnifier icon. Returns the text edit response.
pub fn search_field(ui: &mut Ui, query: &mut String, hint: &str, width: f32) -> Response {
    let p = palette();
    egui::Frame::none()
        .fill(p.input)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(crate::theme::rounding(theme::radius()))
        .inner_margin(Margin::symmetric(8.0, 3.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "search", 15.0, p.muted);
                ui.add(
                    TextEdit::singleline(query)
                        .hint_text(hint)
                        .desired_width(width)
                        .frame(false)
                        .vertical_align(egui::Align::Center),
                )
            })
            .inner
        })
        .inner
}

/// Centered placeholder for empty lists.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, description: &str) {
    let p = palette();
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        icons::paint_at(ui, rect.shrink(6.0), icon, p.faint);
        ui.add_space(6.0);
        ui.label(RichText::new(title).font(theme::font(15.0, "semibold")).color(p.muted));
        ui.label(RichText::new(description).font(theme::font(12.0, "medium")).color(p.faint));
    });
    ui.add_space(24.0);
}

/// Vertical scroll area that fills the available space.
pub fn scroll_area<R>(ui: &mut Ui, id: impl std::hash::Hash, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, add)
        .inner
}

/// Copy text to the system clipboard.
pub fn copy_text(ui: &Ui, text: impl Into<String>) {
    ui.output_mut(|o| o.copied_text = text.into());
}

/// Copy button that also reports success through a tooltip.
pub fn copy_button(ui: &mut Ui, text: &str) -> Response {
    let resp = icon_button(ui, "copy", "Copy to clipboard");
    if resp.clicked() {
        copy_text(ui, text.to_string());
    }
    resp
}

/// Confirmation dialog state.
pub struct Confirm {
    pub open: bool,
    pub title: String,
    pub message: String,
    pub yes_label: String,
    pub danger: bool,
}

impl Confirm {
    pub fn new(title: &str, message: &str) -> Self {
        Self {
            open: false,
            title: title.to_string(),
            message: message.to_string(),
            yes_label: "Confirm".to_string(),
            danger: true,
        }
    }

    pub fn with_yes(mut self, label: &str) -> Self {
        self.yes_label = label.to_string();
        self
    }

    /// Show the dialog; `on_yes` runs when the user confirms.
    pub fn show(&mut self, ctx: &egui::Context, on_yes: impl FnOnce()) {
        if !self.open {
            return;
        }
        let p = palette();
        let mut confirmed = false;
        let mut cancelled = false;
        let mut open = self.open;
        let title = self.title.clone();
        let message = self.message.clone();
        let yes_label = self.yes_label.clone();
        let danger = self.danger;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                ui.label(RichText::new(&message).color(p.muted));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if danger {
                            if danger_button(ui, &yes_label).clicked() {
                                confirmed = true;
                            }
                        } else if primary_button(ui, &yes_label).clicked() {
                            confirmed = true;
                        }
                        if secondary_button(ui, "Cancel").clicked() {
                            cancelled = true;
                        }
                    });
                });
            });
        self.open = open && !cancelled;
        if confirmed {
            self.open = false;
            on_yes();
        }
    }
}

/// Simple labelled text field used by many tools.
pub fn labeled_input(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> Response {
    let p = palette();
    ui.vertical(|ui| {
        ui.label(RichText::new(label).font(theme::font(12.0, "medium")).color(p.muted));
        ui.add(TextEdit::singleline(value).hint_text(hint).desired_width(ui.available_width()))
    })
    .inner
}

/// Multi line monospace editor used for code, JSON and logs.
pub fn code_editor(ui: &mut Ui, id: impl std::hash::Hash, text: &mut String, height: f32) -> Response {
    let p = palette();
    egui::Frame::none()
        .fill(p.input)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(crate::theme::rounding(theme::radius()))
        .inner_margin(Margin::same(10.0))
        .show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt(id)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(text)
                            .font(theme::mono(13.0))
                            .desired_width(f32::INFINITY)
                            .desired_rows((height / 18.0).max(3.0) as usize)
                            .frame(false)
                            .lock_focus(true),
                    )
                })
                .inner
        })
        .inner
}

/// Horizontal separator with reduced contrast.
pub fn soft_separator(ui: &mut Ui) {
    let p = palette();
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, crate::theme::rounding(0), p.border_soft());
}
