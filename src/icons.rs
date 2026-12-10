//! Vector icon registry.
//!
//! All icons are SVG and are rasterised once by egui, then tinted at draw
//! time. Icons come from the Lucide set (ISC) plus a couple of hand written
//! marks for brands that Lucide does not ship.

use egui::{Color32, Image, Response, Sense, Ui, Vec2};
use std::collections::HashMap;
use std::sync::OnceLock;

include!("icons_data.rs");

const EXTRA_ICONS: &[(&str, &str)] = &[
    (
        "github",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="#ffffff"><path d="M12 .5C5.65.5.5 5.65.5 12c0 5.09 3.29 9.4 7.86 10.93.58.1.79-.25.79-.56 0-.28-.01-1.02-.02-2-3.2.7-3.88-1.54-3.88-1.54-.52-1.33-1.28-1.68-1.28-1.68-1.05-.72.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.77 2.7 1.26 3.36.96.1-.75.4-1.26.73-1.55-2.56-.29-5.25-1.28-5.25-5.7 0-1.26.45-2.29 1.19-3.1-.12-.29-.52-1.46.11-3.05 0 0 .97-.31 3.18 1.18a11.07 11.07 0 0 1 5.8 0c2.2-1.49 3.17-1.18 3.17-1.18.63 1.59.23 2.76.12 3.05.74.81 1.18 1.84 1.18 3.1 0 4.43-2.69 5.4-5.26 5.69.41.36.78 1.06.78 2.14 0 1.55-.01 2.8-.01 3.18 0 .31.21.68.8.56A11.5 11.5 0 0 0 23.5 12C23.5 5.65 18.35.5 12 .5Z"/></svg>"##,
    ),
    (
        "alert-triangle",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg>"##,
    ),
    (
        "alert-circle",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 8v4"/><path d="M12 16h.01"/></svg>"##,
    ),
    (
        "tooljar",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3h8v3H8z"/><path d="M6 6h12a1 1 0 0 1 1 1v12a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a1 1 0 0 1 1-1z"/><path d="M10 13h4"/><path d="M12 11v4"/></svg>"##,
    ),
];

fn registry() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut m: HashMap<&'static str, &'static str> = HashMap::new();
        for (k, v) in LUCIDE_ICONS.iter().chain(EXTRA_ICONS.iter()) {
            m.insert(k, v);
        }
        m
    })
}

/// Raw SVG source for an icon name.
pub fn svg(name: &str) -> Option<&'static str> {
    registry().get(name).copied()
}

/// Every known icon name (used by the icon picker in the plugin editor).
pub fn names() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = registry().keys().copied().collect();
    v.sort_unstable();
    v
}

/// Build an [`Image`] for the icon, tinted with `color`.
pub fn image(name: &str, size: f32, color: Color32) -> Option<Image<'static>> {
    let source = svg(name)?;
    Some(
        Image::from_bytes(format!("bytes://icon/{name}.svg"), source.as_bytes())
            .fit_to_exact_size(Vec2::splat(size))
            .tint(color),
    )
}

/// Draw an icon. Unknown names fall back to a small dot so the UI never
/// panics because of a typo in a plugin manifest.
pub fn show(ui: &mut Ui, name: &str, size: f32, color: Color32) -> Response {
    match image(name, size, color) {
        Some(img) => ui.add(img),
        None => {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            ui.painter().circle_filled(rect.center(), size * 0.18, color);
            response
        }
    }
}

/// Draw an icon inside an already allocated rect (used by custom tab bars).
pub fn paint_at(ui: &Ui, rect: egui::Rect, name: &str, color: Color32) {
    if let Some(img) = image(name, rect.height(), color) {
        img.paint_at(ui, rect);
    } else {
        ui.painter().circle_filled(rect.center(), rect.height() * 0.18, color);
    }
}
