//! ToolJar entry point.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod avi;
mod config;
mod dns;
mod fps;
mod fps_overlay;
mod gaming;
mod hwmon;
mod icmp;
mod icons;
mod net;
mod overlay;
mod registry;
mod startup;
mod stats;
mod tabs;
mod theme;
mod tool;
mod tools;
mod tray;
mod ui;
mod util;

use std::sync::Arc;

use crate::app::ToolJarApp;
use crate::config::AppConfig;
use crate::registry::Registry;
use crate::stats::StatsHandle;

const APP_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="#4f8cff"/><g fill="none" stroke="#ffffff" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3h8v3H8z"/><path d="M6 6h12a1 1 0 0 1 1 1v12a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a1 1 0 0 1 1-1z"/><path d="M10 13h4"/><path d="M12 11v4"/></g></svg>"##;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(|s| s.as_str()), Some("--apply-dns") | Some("--reset-dns")) {
        // Elevated helper process: change the DNS and exit immediately.
        std::process::exit(dns::cli_apply(&args));
    }

    // Optional start-up view: `tooljar --tool json-formatter` or `tooljar --tab network`.
    let initial_tool = args
        .iter()
        .position(|a| a == "--tool")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let initial_tab = args
        .iter()
        .position(|a| a == "--tab")
        .and_then(|i| args.get(i + 1))
        .and_then(|name| match name.to_lowercase().as_str() {
            "dashboard" => Some(tool::Tab::Dashboard),
            "system" => Some(tool::Tab::System),
            "network" => Some(tool::Tab::Network),
            "files" => Some(tool::Tab::Files),
            "developer" => Some(tool::Tab::Developer),
            "gaming" => Some(tool::Tab::Gaming),
            "more" => Some(tool::Tab::More),
            "settings" => Some(tool::Tab::Settings),
            _ => None,
        });
    let start_hidden = args.iter().any(|a| a == "--tray" || a == "--hidden");

    let config = AppConfig::load();
    let stats = StatsHandle::start();

    let mut registry = Registry::new();
    tools::register_all(&mut registry);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ToolJar")
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([640.0, 460.0])
            .with_visible(!start_hidden)
            .with_icon(window_icon()),
        ..Default::default()
    };

    let icon = window_icon();
    eframe::run_native(
        "ToolJar",
        options,
        Box::new(move |cc| {
            theme::install_fonts(&cc.egui_ctx);
            // Registers the SVG and image loaders used by the icon set and by
            // tools that render SVG (icons, QR codes, ...).
            egui_extras::install_image_loaders(&cc.egui_ctx);
            let mut app = ToolJarApp::new(cc, config, registry, stats);
            tray::init(&icon);
            if let Some(id) = initial_tool.clone() {
                app.open_tool(&id);
            }
            if let Some(tab) = initial_tab {
                app.open_tab(tab);
            }
            Ok(Box::new(app))
        }),
    )
}

/// Rasterise the SVG logo into the window icon.
fn window_icon() -> Arc<egui::IconData> {
    let fallback = Arc::new(egui::IconData { rgba: vec![0; 4], width: 1, height: 1 });
    use resvg::usvg::TreeParsing;
    let Ok(usvg_tree) = resvg::usvg::Tree::from_str(APP_ICON_SVG, &resvg::usvg::Options::default()) else {
        return fallback;
    };
    let tree = resvg::Tree::from_usvg(&usvg_tree);
    let size = 128u32;
    let Some(mut pixmap) = resvg::tiny_skia::Pixmap::new(size, size) else {
        return fallback;
    };
    tree.render(resvg::tiny_skia::Transform::default(), &mut pixmap.as_mut());
    let data = pixmap.data();
    let mut rgba = Vec::with_capacity(data.len());
    for pixel in data.chunks_exact(4) {
        let a = pixel[3];
        if a == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let unmultiply = |c: u8| ((c as u32 * 255) / a as u32).min(255) as u8;
            rgba.extend_from_slice(&[unmultiply(pixel[0]), unmultiply(pixel[1]), unmultiply(pixel[2]), a]);
        }
    }
    Arc::new(egui::IconData { rgba, width: size, height: size })
}
