//! Theme engine: palettes, fonts and egui style construction.
//!
//! Every widget in ToolJar pulls its colours from [`palette`], so changing the
//! theme or the accent colour in Settings re-colours the whole application.

use egui::style::WidgetVisuals;
use egui::{Color32, FontFamily, FontId, Margin, Rounding, Stroke, Style, TextStyle, Visuals};
use serde::{Deserialize, Serialize};
use std::sync::{OnceLock, RwLock};

/// Built-in theme presets.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreset {
    Graphite,
    Daylight,
    Midnight,
    Nord,
    Rose,
}

impl ThemePreset {
    pub const ALL: [ThemePreset; 5] = [
        ThemePreset::Graphite,
        ThemePreset::Daylight,
        ThemePreset::Midnight,
        ThemePreset::Nord,
        ThemePreset::Rose,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ThemePreset::Graphite => "Graphite",
            ThemePreset::Daylight => "Daylight",
            ThemePreset::Midnight => "Midnight",
            ThemePreset::Nord => "Nord",
            ThemePreset::Rose => "Rose",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ThemePreset::Graphite => "Neutral dark graphite, the default look",
            ThemePreset::Daylight => "Clean light theme for bright rooms",
            ThemePreset::Midnight => "Deep blue-black with a cool accent",
            ThemePreset::Nord => "Soft arctic palette inspired by Nord",
            ThemePreset::Rose => "Warm dark theme with a rose accent",
        }
    }
}

/// Colours used across the UI. All fields are plain `Color32` so they are
/// cheap to copy into painters and widget builders.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub card: Color32,
    pub card_hover: Color32,
    pub input: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    /// Colour of a favourite star.
    pub gold: Color32,
    pub is_dark: bool,
}

impl Palette {
    /// Accent colour blended into the card background (used for selection).
    pub fn accent_soft(&self) -> Color32 {
        mix(self.card, self.accent, 0.22)
    }

    pub fn accent_softest(&self) -> Color32 {
        mix(self.card, self.accent, 0.10)
    }

    pub fn success_soft(&self) -> Color32 {
        mix(self.card, self.success, 0.18)
    }

    pub fn warning_soft(&self) -> Color32 {
        mix(self.card, self.warning, 0.18)
    }

    pub fn danger_soft(&self) -> Color32 {
        mix(self.card, self.danger, 0.18)
    }

    pub fn border_soft(&self) -> Color32 {
        mix(self.card, self.border, 0.6)
    }
}

/// Linear blend between two colours.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgba_unmultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

/// Perceived luminance, used to pick readable text on top of a colour.
pub fn luminance(c: Color32) -> f32 {
    0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32
}

/// Black or white, whichever reads better on `bg`.
pub fn contrast_text(bg: Color32) -> Color32 {
    if luminance(bg) > 140.0 {
        Color32::from_rgb(16, 18, 22)
    } else {
        Color32::WHITE
    }
}

/// Rounded corners helper that takes the pixel radius chosen in Settings.
pub fn rounding(radius: u8) -> Rounding {
    Rounding::same(radius as f32)
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, ((hex >> 8) & 0xff) as u8, (hex & 0xff) as u8)
}

static CURRENT: OnceLock<RwLock<Palette>> = OnceLock::new();
static RADIUS: OnceLock<RwLock<u8>> = OnceLock::new();
static ANIMATIONS: OnceLock<RwLock<bool>> = OnceLock::new();

fn store() -> &'static RwLock<Palette> {
    CURRENT.get_or_init(|| RwLock::new(preset_palette(ThemePreset::Graphite, rgb(0x4f8cff))))
}

/// The palette currently applied to the UI.
pub fn palette() -> Palette {
    *store().read().expect("theme lock poisoned")
}

/// Corner radius (in pixels) chosen in Settings.
pub fn radius() -> u8 {
    *RADIUS.get_or_init(|| RwLock::new(10)).read().expect("theme lock poisoned")
}

/// Build the palette for a preset plus an accent colour.
pub fn preset_palette(preset: ThemePreset, accent: Color32) -> Palette {
    let (bg, panel, card, card_hover, input, border, text, muted, faint, is_dark) = match preset {
        ThemePreset::Graphite => (
            rgb(0x0e1116),
            rgb(0x12161d),
            rgb(0x171c24),
            rgb(0x1e2530),
            rgb(0x10141a),
            rgb(0x262d39),
            rgb(0xe6e9ef),
            rgb(0x9099aa),
            rgb(0x5d6677),
            true,
        ),
        ThemePreset::Daylight => (
            rgb(0xf3f5f9),
            rgb(0xffffff),
            rgb(0xffffff),
            rgb(0xf0f3f8),
            rgb(0xf7f9fc),
            rgb(0xdfe5ee),
            rgb(0x151a22),
            rgb(0x5d6878),
            rgb(0x97a1b0),
            false,
        ),
        ThemePreset::Midnight => (
            rgb(0x070b14),
            rgb(0x0b111d),
            rgb(0x111827),
            rgb(0x182235),
            rgb(0x0a101b),
            rgb(0x1e2a3d),
            rgb(0xe4ecf7),
            rgb(0x8a9bb5),
            rgb(0x55647d),
            true,
        ),
        ThemePreset::Nord => (
            rgb(0x242933),
            rgb(0x2b303b),
            rgb(0x323846),
            rgb(0x3b4252),
            rgb(0x262b35),
            rgb(0x434c5e),
            rgb(0xeceff4),
            rgb(0xa9b3c4),
            rgb(0x7b8798),
            true,
        ),
        ThemePreset::Rose => (
            rgb(0x120d11),
            rgb(0x191319),
            rgb(0x211a21),
            rgb(0x2b222b),
            rgb(0x151016),
            rgb(0x362b36),
            rgb(0xf2e9ee),
            rgb(0xa5949e),
            rgb(0x6d5d68),
            true,
        ),
    };

    Palette {
        bg,
        panel,
        card,
        card_hover,
        input,
        border,
        text,
        muted,
        faint,
        accent,
        on_accent: contrast_text(accent),
        success: if is_dark { rgb(0x3dd68c) } else { rgb(0x129a5a) },
        warning: if is_dark { rgb(0xf5a524) } else { rgb(0xc77a06) },
        danger: if is_dark { rgb(0xf2576b) } else { rgb(0xd6304a) },
        gold: if is_dark { rgb(0xffc83d) } else { rgb(0xe0a100) },
        is_dark,
    }
}

/// Theme related settings persisted in the config file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub preset: ThemePreset,
    /// Accent colour as `#rrggbb`.
    pub accent: String,
    /// Global UI scale (zoom factor).
    pub ui_scale: f32,
    /// Corner radius in pixels for cards and buttons.
    pub corner_radius: u8,
    /// Animate tab indicator and hover transitions.
    pub animations: bool,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            preset: ThemePreset::Graphite,
            accent: "#4f8cff".to_string(),
            ui_scale: 1.0,
            corner_radius: 10,
            animations: true,
        }
    }
}

/// Parse `#rrggbb` (or `rrggbb`) into a colour, falling back to `fallback`.
pub fn parse_hex(hex: &str, fallback: Color32) -> Color32 {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let Ok(v) = u32::from_str_radix(s, 16) {
            return rgb(v);
        }
    }
    fallback
}

pub fn to_hex(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn font_family(name: &str) -> FontFamily {
    FontFamily::Name(name.to_string().into())
}

/// Install the ToolJar fonts. Inter is used for the UI, JetBrains Mono for
/// code, Vazirmatn adds Persian/Arabic glyph coverage and the egui defaults
/// stay as a last-resort fallback.
pub fn install_fonts(ctx: &egui::Context) {

    let mut defs = egui::FontDefinitions::default();
    let mut add = |key: &str, bytes: &'static [u8]| {
        defs.font_data
            .insert(key.to_string(), egui::FontData::from_owned(bytes.to_vec()));
    };
    add("Inter-Regular", include_bytes!("../assets/fonts/Inter-Regular.ttf"));
    add("Inter-Medium", include_bytes!("../assets/fonts/Inter-Medium.ttf"));
    add("Inter-SemiBold", include_bytes!("../assets/fonts/Inter-SemiBold.ttf"));
    add("Inter-Bold", include_bytes!("../assets/fonts/Inter-Bold.ttf"));
    add("JetBrainsMono-Regular", include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"));
    add("JetBrainsMono-Bold", include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf"));
    add("Vazirmatn", include_bytes!("../assets/fonts/Vazirmatn-Regular.ttf"));

    let fallback = vec!["Vazirmatn".to_string(), "NotoEmoji-Regular".to_string(), "emoji-icon-font".to_string()];

    defs.families.insert(
        FontFamily::Proportional,
        [vec!["Inter-Regular".to_string()], fallback.clone()].concat(),
    );
    defs.families.insert(
        FontFamily::Monospace,
        [vec!["JetBrainsMono-Regular".to_string()], fallback.clone()].concat(),
    );
    for (name, font) in [
        ("medium", "Inter-Medium"),
        ("semibold", "Inter-SemiBold"),
        ("bold", "Inter-Bold"),
        ("mono-bold", "JetBrainsMono-Bold"),
    ] {
        defs.families
            .insert(font_family(name), [vec![font.to_string()], fallback.clone()].concat());
    }

    ctx.set_fonts(defs);
}

/// Font id helper for the named weight families.
pub fn font(size: f32, weight: &str) -> FontId {
    FontId::new(size, font_family(weight))
}

/// Apply the theme to the given context.
pub fn apply(ctx: &egui::Context, settings: &ThemeSettings) {
    let accent = parse_hex(&settings.accent, rgb(0x4f8cff));
    let p = preset_palette(settings.preset, accent);
    *store().write().expect("theme lock poisoned") = p;
    *RADIUS.get_or_init(|| RwLock::new(10)).write().expect("theme lock poisoned") = settings.corner_radius;
    *ANIMATIONS.get_or_init(|| RwLock::new(true)).write().expect("theme lock poisoned") = settings.animations;

    let r = settings.corner_radius;
    let mut style = Style::default();
    style.visuals = if p.is_dark { Visuals::dark() } else { Visuals::light() };

    let widget = |bg: Color32, border: Color32, fg: Color32, radius: u8| WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::new(1.0_f32, border),
        rounding: rounding(radius),
        fg_stroke: Stroke::new(1.0_f32, fg),
        expansion: 0.0,
    };

    let v = &mut style.visuals;
    // Every interactive widget turns the cursor into a pointing hand.
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);
    v.window_fill = p.panel;
    v.panel_fill = p.bg;
    v.extreme_bg_color = p.input;
    v.faint_bg_color = p.card;
    v.code_bg_color = p.input;
    v.window_rounding = rounding(r + 2);
    v.menu_rounding = rounding(r);
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 8.0),
        blur: 24.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if p.is_dark { 120 } else { 40 }),
    };
    v.popup_shadow = v.window_shadow;
    v.override_text_color = Some(p.text);
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = mix(p.card, p.accent, 0.45);
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.striped = false;
    v.indent_has_left_vline = false;
    v.slider_trailing_fill = true;

    v.widgets.noninteractive = widget(p.card, p.border, p.muted, r);
    v.widgets.inactive = widget(p.card, p.border, p.text, r);
    v.widgets.hovered = widget(p.card_hover, mix(p.border, p.accent, 0.6), p.text, r);
    v.widgets.active = widget(p.accent_soft(), p.accent, p.text, r);
    v.widgets.open = widget(p.card_hover, p.border, p.text, r);

    let sp = &mut style.spacing;
    sp.item_spacing = egui::vec2(8.0, 6.0);
    sp.button_padding = egui::vec2(12.0, 7.0);
    sp.menu_margin = Margin::same(6.0);
    sp.window_margin = Margin::same(12.0);
    sp.indent = 16.0;
    sp.interact_size = egui::vec2(24.0, 28.0);
    sp.slider_width = 160.0;
    sp.combo_width = 160.0;
    let mut scroll = sp.scroll;
    scroll.bar_width = 7.0;
    scroll.bar_inner_margin = 2.0;
    scroll.bar_outer_margin = 2.0;
    sp.scroll = scroll;

    style.text_styles = [
        (TextStyle::Heading, font(22.0, "semibold")),
        (TextStyle::Body, font(14.0, "medium")),
        (TextStyle::Button, font(14.0, "medium")),
        (TextStyle::Small, font(12.0, "medium")),
        (TextStyle::Monospace, mono(13.0)),
    ]
    .into_iter()
    .collect();

    ctx.set_zoom_factor(settings.ui_scale.clamp(0.7, 2.0));
    style.animation_time = if settings.animations { 0.12 } else { 0.0 };
    ctx.set_style(style);
}

/// Monospace font id (used by code editors).
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}
