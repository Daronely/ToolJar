//! Always-on-top frame rate counter.
//!
//! A small transparent window that sits in one of the screen corners and shows
//! the current frame rate. When an Event Tracing session is running it shows
//! the frame rate of the selected game, otherwise the frame rate of the
//! ToolJar window.

use egui::{Color32, Margin, RichText, Ui, Vec2};

use crate::config::{FpsOverlaySettings, OverlayCorner};
use crate::fps::{self, FpsSample};
use crate::theme::{font, palette};

const WIDTH: f32 = 176.0;

fn size_of(settings: &FpsOverlaySettings) -> Vec2 {
    let mut height = 54.0;
    if settings.show_frame_time {
        height += 20.0;
    }
    if settings.show_target {
        height += 18.0;
    }
    Vec2::new(WIDTH, height)
}

/// Screen position of the counter for a corner.
fn position(corner: OverlayCorner, size: Vec2) -> [f32; 2] {
    let screen = crate::tools::screenshot::primary_screen();
    let (x, y, width, height) = match screen {
        Some(rect) => (rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32),
        None => (0.0, 0.0, 1920.0, 1080.0),
    };
    let margin = 16.0;
    match corner {
        OverlayCorner::TopLeft => [x + margin, y + margin],
        OverlayCorner::TopRight => [x + width - size.x - margin, y + margin],
        OverlayCorner::BottomLeft => [x + margin, y + height - size.y - margin],
        OverlayCorner::BottomRight => [x + width - size.x - margin, y + height - size.y - margin],
        OverlayCorner::TopCenter => [x + (width - size.x) / 2.0, y + margin],
    }
}

fn target_name() -> String {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(u32, String)>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let Some(pid) = fps::target() else { return String::new() };
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().map(|(cached, _)| *cached == pid).unwrap_or(false) {
        return guard.as_ref().map(|(_, name)| name.clone()).unwrap_or_default();
    }
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
    let name = sys
        .process(sysinfo::Pid::from_u32(pid))
        .map(|p| p.name().to_string_lossy().to_string())
        .unwrap_or_else(|| format!("PID {pid}"));
    *guard = Some((pid, name.clone()));
    name
}

fn body(ui: &mut Ui, settings: &FpsOverlaySettings) {
    let p = palette();
    let (sample, label): (FpsSample, String) = match fps::sample() {
        Some(sample) => (sample, target_name()),
        None => (fps::self_sample(), "ToolJar window".to_string()),
    };

    let color = if sample.fps >= 55.0 {
        p.success
    } else if sample.fps >= 30.0 {
        p.warning
    } else {
        p.danger
    };

    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{:.0}", sample.fps)).font(font(26.0, "bold")).color(color));
        ui.vertical(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("FPS").font(font(11.0, "semibold")).color(p.muted));
            if settings.show_frame_time {
                ui.label(RichText::new(format!("{:.1} ms", sample.frame_ms)).font(font(11.0, "medium")).color(p.muted));
            }
        });
    });
    if settings.show_target && !label.is_empty() {
        ui.label(
            RichText::new(crate::util::truncate_middle(&label, 22))
                .font(font(11.0, "medium"))
                .color(p.faint),
        );
    }
}

/// Draw the counter. Call every frame while it is enabled.
pub fn show(ctx: &egui::Context, settings: &FpsOverlaySettings) {
    let id = egui::ViewportId::from_hash_of("tooljar_fps_overlay");
    let size = size_of(settings);
    let builder = egui::ViewportBuilder::default()
        .with_title("ToolJar FPS")
        .with_inner_size(size)
        .with_position(position(settings.corner, size))
        .with_always_on_top()
        .with_decorations(false)
        .with_resizable(false)
        .with_transparent(true);

    ctx.show_viewport_immediate(id, builder, |ctx, class| {
        if class == egui::ViewportClass::Embedded {
            egui::Window::new("FPS")
                .collapsible(false)
                .resizable(false)
                .title_bar(false)
                .show(ctx, |ui| body(ui, settings));
            return;
        }
        let p = palette();
        let frame = egui::Frame::none()
            .fill(Color32::from_rgba_unmultiplied(p.panel.r(), p.panel.g(), p.panel.b(), 210))
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(crate::theme::rounding(10))
            .inner_margin(Margin::symmetric(12.0, 8.0));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| body(ui, settings));
    });
}
