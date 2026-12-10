//! Plugins tab: inspect, rescan and learn about plugins.

use egui::{RichText, Ui};

use crate::icons;
use crate::plugin::PluginManager;
use crate::registry::Registry;
use crate::theme::{font, palette};
use crate::tool::Toasts;
use crate::ui;

pub fn show(
    ui: &mut Ui,
    plugins: &PluginManager,
    registry: &Registry,
    rescan: &mut bool,
    toasts: &mut Toasts,
) {
    let p = palette();
    ui::scroll_area(ui, "plugins_scroll", |ui| {
        ui.set_max_width(900.0);
        ui::page_header(ui, "plug", "Plugins", "Extend ToolJar with your own tools", |ui| {
            if ui::primary_button(ui, "Rescan").clicked() {
                *rescan = true;
            }
        });
        ui.add_space(6.0);

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "folder-open", 16.0, p.accent);
                ui.add_space(2.0);
                ui::card_title(ui, "Plugin folder");
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new("ToolJar loads every .dll / .so in this folder at start-up.")
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui::secondary_button(ui, "Open folder").clicked() {
                    let dir = crate::config::default_plugin_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = open::that_detached(&dir);
                }
                if ui::secondary_button(ui, "Copy path").clicked() {
                    ui::copy_text(ui, crate::config::default_plugin_dir().to_string_lossy().to_string());
                    toasts.success("Plugin folder path copied");
                }
            });
        });
        ui.add_space(12.0);

        ui::section_label(ui, "Installed");
        if plugins.plugins.is_empty() {
            ui::card(ui, |ui| {
                ui::empty_state(
                    ui,
                    "package",
                    "No plugins installed",
                    "Build a plugin against the plugin-api crate and drop it in the folder above",
                );
            });
        } else {
            for plugin in &plugins.plugins {
                ui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::show(ui, "package", 16.0, if plugin.enabled { p.accent } else { p.faint });
                        ui.add_space(2.0);
                        ui.label(RichText::new(&plugin.name).font(font(14.0, "semibold")).color(p.text));
                        if !plugin.version.is_empty() {
                            ui::badge(ui, &plugin.version, p.accent);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui::badge(
                                ui,
                                if plugin.enabled { "Loaded" } else { "Disabled" },
                                if plugin.enabled { p.success } else { p.warning },
                            );
                        });
                    });
                    if !plugin.author.is_empty() {
                        ui.label(RichText::new(format!("by {}", plugin.author)).font(font(12.0, "medium")).color(p.muted));
                    }
                    if !plugin.description.is_empty() {
                        ui.label(RichText::new(&plugin.description).font(font(12.0, "medium")).color(p.muted));
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(&plugin.file_name).font(crate::theme::mono(11.0)).color(p.faint));
                    if !plugin.tool_ids.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            for id in &plugin.tool_ids {
                                ui::badge(ui, id, p.muted);
                            }
                        });
                    }
                });
                ui.add_space(8.0);
            }
        }

        if !plugins.errors.is_empty() {
            ui::section_label(ui, "Errors");
            for (file, error) in &plugins.errors {
                ui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::show(ui, "alert-circle", 16.0, p.danger);
                        ui.add_space(2.0);
                        ui.label(RichText::new(file).font(font(13.0, "semibold")).color(p.text));
                    });
                    ui.label(RichText::new(error).font(font(12.0, "medium")).color(p.danger));
                });
                ui.add_space(8.0);
            }
        }

        ui::section_label(ui, "Registered tools");
        ui::card_flush(ui, |ui| {
            let mut current_tab = None;
            for entry in registry.entries() {
                if current_tab != Some(entry.info.tab) {
                    current_tab = Some(entry.info.tab);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(entry.info.tab.title().to_uppercase())
                            .font(font(11.0, "semibold"))
                            .color(p.faint),
                    );
                }
                ui.horizontal(|ui| {
                    icons::show(ui, entry.info.icon, 15.0, p.muted);
                    ui.add_space(4.0);
                    ui.label(RichText::new(entry.info.name).color(p.text));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        match &entry.plugin {
                            Some(plugin) => ui::badge(ui, plugin, p.accent),
                            None => ui::badge(ui, "built-in", p.faint),
                        };
                    });
                });
                ui::soft_separator(ui);
            }
        });
        ui.add_space(12.0);

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "code", 16.0, p.accent);
                ui.add_space(2.0);
                ui::card_title(ui, "Writing a plugin");
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Plugins export a single C symbol, tooljar_plugin_init, which returns a table of tools. \
                     The plugin-api crate in the repository wraps the ABI and provides a declare_plugin! macro.",
                )
                .font(font(12.0, "medium"))
                .color(p.muted),
            );
            ui.add_space(8.0);
            if ui::secondary_button(ui, "Open plugin documentation").clicked() {
                let _ = open::that_detached(format!("{}/blob/main/docs/plugins.md", env!("CARGO_PKG_REPOSITORY")));
            }
        });
        ui.add_space(18.0);
    });
}
