//! Settings tab: appearance, behaviour, overlay, start-up and about.

use egui::{Color32, RichText, Sense, Ui, Vec2};

use crate::config::{AppConfig, AUTHOR_BIO, AUTHOR_GITHUB, AUTHOR_NAME};
use crate::icons;
use crate::startup;
use crate::tabs::dashboard::responsive_grid;
use crate::theme::{self, font, parse_hex, to_hex, ThemePreset};
use crate::tool::Toasts;
use crate::ui;

const ACCENTS: [(&str, u32); 8] = [
    ("Blue", 0x4f8cff),
    ("Violet", 0x8b5cf6),
    ("Teal", 0x14b8a6),
    ("Green", 0x22c55e),
    ("Amber", 0xf59e0b),
    ("Rose", 0xf43f5e),
    ("Cyan", 0x06b6d4),
    ("Indigo", 0x6366f1),
];

pub fn show(ui: &mut Ui, config: &mut AppConfig, changed: &mut bool, toasts: &mut Toasts) {
    let before = config.theme.clone();
    let p = theme::palette();
    let user = crate::util::current_user();

    ui::scroll_area(ui, "settings_scroll", |ui| {
        ui.vertical_centered(|ui| {
            ui.set_max_width(920.0);
            ui::page_header(ui, "settings", "Settings", "Personalise ToolJar and manage your data", |_| {});
            ui.add_space(6.0);

            // ---------------------------------------------------------- appearance
            ui::section_label(ui, "Appearance");
            ui::card(ui, |ui| {
                ui::card_title(ui, "Theme");
                ui.label(
                    RichText::new("Choose a base palette. The accent colour below is applied on top.")
                        .font(font(12.0, "medium"))
                        .color(p.muted),
                );
                ui.add_space(10.0);

                responsive_grid(ui, 180.0, ThemePreset::ALL.len(), |ui, index| {
                    let preset = ThemePreset::ALL[index];
                    let pal = theme::preset_palette(preset, theme::parse_hex(&config.theme.accent, p.accent));
                    let selected = config.theme.preset == preset;
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), Sense::click());
                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.painter().rect_filled(rect, theme::rounding(theme::radius()), pal.bg);
                    ui.painter().rect_stroke(
                        rect,
                        theme::rounding(theme::radius()),
                        egui::Stroke::new(
                            if selected { 2.0 } else { 1.0_f32 },
                            if selected { p.accent } else { pal.border },
                        ),
                    );
                    let mut x = rect.left() + 12.0;
                    for color in [pal.card, pal.accent, pal.success, pal.warning] {
                        let swatch = egui::Rect::from_min_size(egui::pos2(x, rect.top() + 12.0), Vec2::splat(14.0));
                        ui.painter().rect_filled(swatch, theme::rounding(4), color);
                        x += 18.0;
                    }
                    ui.painter().text(
                        egui::pos2(rect.left() + 12.0, rect.bottom() - 16.0),
                        egui::Align2::LEFT_CENTER,
                        preset.name(),
                        font(13.0, "semibold"),
                        pal.text,
                    );
                    if resp.on_hover_text(preset.description()).clicked() {
                        config.theme.preset = preset;
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        ThemePreset::ALL
                            .iter()
                            .find(|t| **t == config.theme.preset)
                            .map(|t| t.description())
                            .unwrap_or_default(),
                    )
                    .font(font(12.0, "medium"))
                    .color(p.faint),
                );
            });

            ui.add_space(10.0);
            ui::card(ui, |ui| {
                ui::card_title(ui, "Accent colour");
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let current = parse_hex(&config.theme.accent, p.accent);
                    for (name, value) in ACCENTS {
                        let color = Color32::from_rgb((value >> 16) as u8, ((value >> 8) & 0xff) as u8, (value & 0xff) as u8);
                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        ui.painter().rect_filled(rect, theme::rounding(14), color);
                        if current == color {
                            ui.painter().rect_stroke(rect, theme::rounding(14), egui::Stroke::new(2.0_f32, p.text));
                        }
                        if resp.on_hover_text(name).clicked() {
                            config.theme.accent = to_hex(color);
                        }
                        ui.add_space(2.0);
                    }
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Custom hex").font(font(12.0, "medium")).color(p.muted));
                    let mut text = config.theme.accent.clone();
                    let resp = ui.add(egui::TextEdit::singleline(&mut text).desired_width(110.0).font(theme::mono(13.0)));
                    if resp.changed() {
                        config.theme.accent = text;
                    }
                    let parsed = parse_hex(&config.theme.accent, p.accent);
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                    ui.painter().rect_filled(rect, theme::rounding(6), parsed);
                });
                ui.add_space(12.0);

                ui::card_title(ui, "Interface");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(120.0, 24.0), egui::Label::new(RichText::new("UI scale").color(p.text)));
                    ui.add(egui::Slider::new(&mut config.theme.ui_scale, 0.8..=1.6).step_by(0.05).suffix("x"));
                });
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(120.0, 24.0), egui::Label::new(RichText::new("Corner radius").color(p.text)));
                    ui.add(egui::Slider::new(&mut config.theme.corner_radius, 0..=18).suffix(" px"));
                });
                ui::switch_row(ui, "Animations", "Smooth transitions on tabs and buttons", &mut config.theme.animations);
            });

            // ------------------------------------------------------------ behaviour
            ui.add_space(14.0);
            ui::section_label(ui, "Behaviour");
            ui::card(ui, |ui| {
                ui::switch_row(
                    ui,
                    "Close to the notification area",
                    "Closing the window keeps ToolJar running in the tray",
                    &mut config.minimize_to_tray,
                );
                ui::soft_separator(ui);
                ui::switch_row(
                    ui,
                    "Start with Windows",
                    "Register ToolJar in the current user's start-up entries",
                    &mut config.run_on_startup,
                );
                ui::soft_separator(ui);
                ui::switch_row(
                    ui,
                    "Confirm destructive actions",
                    "Ask before deleting files, killing processes or stopping services",
                    &mut config.confirm_destructive,
                );
                ui::soft_separator(ui);
                ui::switch_row(
                    ui,
                    "Remember clipboard history",
                    "Keep clipboard entries between sessions",
                    &mut config.clipboard_history,
                );
                ui::soft_separator(ui);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Process list refresh").color(p.text));
                        ui.label(
                            RichText::new("How often the process manager updates").font(font(12.0, "medium")).color(p.muted),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Slider::new(&mut config.process_refresh_ms, 500..=5000).step_by(250.0).suffix(" ms"));
                    });
                });
            });

            // -------------------------------------------------------------- overlay
            ui.add_space(14.0);
            ui::section_label(ui, "System overlay");
            ui::card(ui, |ui| {
                ui::switch_row(
                    ui,
                    "Show overlay",
                    "A small always-on-top window with live system usage",
                    &mut config.overlay.enabled,
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let chip = |ui: &mut Ui, label: &str, value: &mut bool| {
                        let selected = *value;
                        let text = RichText::new(label).color(if selected { p.on_accent } else { p.muted });
                        let resp = ui.add(
                            egui::Button::new(text)
                                .fill(if selected { p.accent } else { p.card })
                                .rounding(theme::rounding(14)),
                        );
                        if resp.clicked() {
                            *value = !selected;
                        }
                    };
                    chip(ui, "CPU", &mut config.overlay.show_cpu);
                    chip(ui, "Memory", &mut config.overlay.show_memory);
                    chip(ui, "Temperature", &mut config.overlay.show_temperature);
                    chip(ui, "Network", &mut config.overlay.show_network);
                    chip(ui, "Disk", &mut config.overlay.show_disk);
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_sized(Vec2::new(120.0, 24.0), egui::Label::new(RichText::new("Opacity").color(p.text)));
                    ui.add(egui::Slider::new(&mut config.overlay.opacity, 0.4..=1.0).step_by(0.02));
                });
                ui::soft_separator(ui);
                ui::switch_row(
                    ui,
                    "FPS counter",
                    "An always-on-top frame rate counter you can place in any corner",
                    &mut config.fps.enabled,
                );
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(Vec2::new(120.0, 24.0), egui::Label::new(RichText::new("Position").color(p.text)));
                    egui::ComboBox::from_id_salt("settings_fps_corner")
                        .selected_text(config.fps.corner.name())
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for corner in crate::config::OverlayCorner::ALL {
                                ui.selectable_value(&mut config.fps.corner, corner, corner.name());
                            }
                        });
                });
                ui::switch_row(ui, "Show frame time", "Add the milliseconds line to the counter", &mut config.fps.show_frame_time);
            });

            // ----------------------------------------------------------------- about
            ui.add_space(14.0);
            ui::section_label(ui, "About");
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                    ui.painter().rect_filled(rect, theme::rounding(12), p.accent);
                    icons::paint_at(ui, rect.shrink(9.0), "tooljar", p.on_accent);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("ToolJar {}", env!("CARGO_PKG_VERSION")))
                                .font(font(16.0, "semibold"))
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(env!("CARGO_PKG_DESCRIPTION")).font(font(12.0, "medium")).color(p.muted),
                        );
                    });
                });
                ui.add_space(10.0);
                ui::kv_row(ui, "Signed in as", if user.is_empty() { "unknown" } else { &user });
                ui::kv_row(ui, "Author", AUTHOR_NAME);
                ui::kv_row(ui, "Repository", env!("CARGO_PKG_REPOSITORY"));
                ui::kv_row(ui, "License", env!("CARGO_PKG_LICENSE"));
                ui::kv_row(ui, "Config file", &AppConfig::path().to_string_lossy());
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui::secondary_button(ui, "Open GitHub profile").clicked() {
                        let _ = open::that_detached(AUTHOR_GITHUB);
                    }
                    if ui::secondary_button(ui, "Open ToolJar repository").clicked() {
                        let _ = open::that_detached(env!("CARGO_PKG_REPOSITORY"));
                    }
                    if ui::secondary_button(ui, "Open config folder").clicked() {
                        if let Some(parent) = AppConfig::path().parent() {
                            let _ = std::fs::create_dir_all(parent);
                            let _ = open::that_detached(parent);
                        }
                    }
                });
            });

            // --------------------------------------------------------------- author
            ui.add_space(14.0);
            ui::section_label(ui, "Creator");
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                    ui.painter().rect_filled(rect, theme::rounding(20), p.accent_soft());
                    icons::paint_at(ui, rect.shrink(10.0), "github", p.accent);
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(AUTHOR_NAME).font(font(15.0, "semibold")).color(p.text));
                        ui.label(RichText::new(AUTHOR_BIO).font(font(12.0, "medium")).color(p.muted));
                    });
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new("These details are part of the application and cannot be edited here.")
                        .font(font(11.0, "medium"))
                        .color(p.faint),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(AUTHOR_GITHUB).font(theme::mono(12.0)).color(p.text));
                    ui.add_space(4.0);
                    ui::copy_button(ui, AUTHOR_GITHUB);
                });
            });

            // -------------------------------------------------------------- maintenance
            ui.add_space(14.0);
            ui::section_label(ui, "Maintenance");
            ui::card(ui, |ui| {
                ui.label(
                    RichText::new("Resetting removes the saved configuration file and restores the defaults.")
                        .font(font(12.0, "medium"))
                        .color(p.muted),
                );
                ui.add_space(8.0);
                let mut reset = false;
                if ui::danger_button(ui, "Reset settings").clicked() {
                    reset = true;
                }
                if reset {
                    let _ = std::fs::remove_file(AppConfig::path());
                    let keep_startup = config.run_on_startup;
                    *config = AppConfig::default();
                    config.run_on_startup = keep_startup;
                    toasts.success("Settings reset to defaults");
                }
                if !startup::is_enabled() && config.run_on_startup {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("The start-up entry could not be verified.")
                            .font(font(12.0, "medium"))
                            .color(p.warning),
                    );
                }
            });
            ui.add_space(18.0);
        });
    });

    if before.preset != config.theme.preset
        || before.accent != config.theme.accent
        || before.ui_scale != config.theme.ui_scale
        || before.corner_radius != config.theme.corner_radius
        || before.animations != config.theme.animations
    {
        *changed = true;
    }
}
