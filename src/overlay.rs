//! Floating always-on-top overlay with live system usage.

use egui::{Color32, Margin, Sense, Ui, Vec2};

use crate::config::OverlaySettings;
use crate::icons;
use crate::stats::StatsHandle;
use crate::theme::{font, palette};
use crate::util::{format_bytes, format_rate};

/// Draw the overlay viewport. Call every frame while it is enabled.
pub fn show(ctx: &egui::Context, settings: &mut OverlaySettings, stats: &StatsHandle) {
    let id = egui::ViewportId::from_hash_of("tooljar_overlay");
    let builder = egui::ViewportBuilder::default()
        .with_title("ToolJar Overlay")
        .with_inner_size([236.0, 168.0])
        .with_min_inner_size([180.0, 110.0])
        .with_always_on_top()
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true);

    ctx.show_viewport_immediate(id, builder, |ctx, class| {
        if class == egui::ViewportClass::Embedded {
            // Backend without multi-viewport support: draw a floating window instead.
            let mut open = true;
            egui::Window::new("ToolJar overlay")
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ctx, |ui| overlay_body(ui, settings, stats));
            if !open {
                settings.enabled = false;
            }
            return;
        }

        let p = palette();
        let alpha = (settings.opacity.clamp(0.2, 1.0) * 255.0) as u8;
        let fill = Color32::from_rgba_unmultiplied(p.panel.r(), p.panel.g(), p.panel.b(), alpha);
        let frame = egui::Frame::none()
            .fill(fill)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(crate::theme::rounding(12))
            .inner_margin(Margin::same(12.0));

        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            // Dragging anywhere on the overlay moves the window.
            let resp = ui.interact(ui.max_rect(), egui::Id::new("overlay_drag"), Sense::click_and_drag());
            if resp.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            overlay_body(ui, settings, stats);
        });
    });
}

fn overlay_body(ui: &mut Ui, settings: &mut OverlaySettings, stats: &StatsHandle) {
    let p = palette();
    let snap = stats.snapshot();

    ui.horizontal(|ui| {
        icons::show(ui, "tooljar", 14.0, p.accent);
        ui.add_space(2.0);
        ui.label(egui::RichText::new("ToolJar").font(font(12.0, "semibold")).color(p.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let resp = crate::ui::icon_button(ui, "x", "Close overlay");
            if resp.clicked() {
                settings.enabled = false;
            }
        });
    });
    ui.add_space(6.0);

    let mut row = |ui: &mut Ui, icon: &str, label: &str, value: String, color: Color32, fraction: Option<f32>| {
        ui.horizontal(|ui| {
            icons::show(ui, icon, 13.0, color);
            ui.add_space(2.0);
            ui.label(egui::RichText::new(label).font(font(11.0, "medium")).color(p.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(value).font(font(12.0, "semibold")).color(p.text));
            });
        });
        if let Some(f) = fraction {
            crate::ui::progress_bar(ui, f, color);
            ui.add_space(3.0);
        }
    };

    if settings.show_cpu {
        row(ui, "cpu", "CPU", format!("{:.0}%", snap.cpu_usage), p.accent, Some(snap.cpu_usage / 100.0));
    }
    if settings.show_memory {
        row(
            ui,
            "memory-stick",
            "Memory",
            format!("{:.0}%", snap.mem_percent()),
            p.success,
            Some(snap.mem_percent() / 100.0),
        );
    }
    if settings.show_temperature {
        let text = snap.cpu_temp.map(|t| format!("{t:.0} °C")).unwrap_or_else(|| "n/a".to_string());
        row(ui, "thermometer", "Temp", text, p.danger, None);
    }
    if settings.show_network {
        row(ui, "arrow-down", "Down", format_rate(snap.rx_rate), p.warning, None);
        row(ui, "arrow-up", "Up", format_rate(snap.tx_rate), p.warning, None);
    }
    if settings.show_disk {
        if let Some(disk) = snap.disks.iter().find(|d| !d.removable && d.total > 0) {
            let used = disk.used();
            let fraction = used as f32 / disk.total.max(1) as f32;
            row(
                ui,
                "hard-drive",
                "Disk",
                format!("{} free", format_bytes(disk.available)),
                p.accent,
                Some(fraction),
            );
        }
    }

    ui.add_space(2.0);
    let _ = Vec2::ZERO;
}
