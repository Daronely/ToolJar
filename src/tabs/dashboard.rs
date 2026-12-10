//! Dashboard: greeting, live system tiles, quick access and DNS quick switch.

use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Sense, Ui, Vec2};

use crate::dns;
use crate::icons;
use crate::registry::Registry;
use crate::theme::{font, mix, palette};
use crate::tool::{Job, Tab, ToolCtx};
use crate::ui;
use crate::util::{format_bytes, format_duration, format_rate, truncate_middle};

/// State of the DNS quick switch widget.
pub struct DnsQuickState {
    pub selected: Option<String>,
    pub servers: Vec<String>,
    pub adapters: usize,
    pub last_refresh: Option<Instant>,
    pub apply_job: Job<Result<String, String>>,
    pub flush_job: Job<Result<String, String>>,
    pub status: Option<(bool, String)>,
}

impl Default for DnsQuickState {
    fn default() -> Self {
        Self {
            selected: None,
            servers: Vec::new(),
            adapters: 0,
            last_refresh: None,
            apply_job: Job::default(),
            flush_job: Job::default(),
            status: None,
        }
    }
}

impl DnsQuickState {
    fn refresh(&mut self) {
        let adapters = dns::adapters();
        self.adapters = adapters.iter().filter(|a| a.connected).count();
        self.servers = dns::current_servers();
        self.last_refresh = Some(Instant::now());
    }
}

pub fn show(
    ui: &mut Ui,
    ctx: &mut ToolCtx,
    registry: &Registry,
    dns: &mut DnsQuickState,
    customize_open: &mut bool,
) {
    if dns.last_refresh.map(|t| t.elapsed() > Duration::from_secs(3)).unwrap_or(true) {
        dns.refresh();
    }
    if let Some(result) = dns.apply_job.poll() {
        match result {
            Ok(msg) => {
                dns.status = Some((true, msg.clone()));
                ctx.toasts.success(msg);
                dns.refresh();
            }
            Err(e) => {
                dns.status = Some((false, e.clone()));
                ctx.toasts.error(e);
            }
        }
    }
    if let Some(result) = dns.flush_job.poll() {
        match result {
            Ok(msg) => ctx.toasts.success(msg),
            Err(e) => ctx.toasts.error(e),
        }
    }

    ui::scroll_area(ui, "dashboard_scroll", |ui| {
        greeting(ui, ctx);
        ui.add_space(14.0);
        stat_tiles(ui, ctx);
        ui.add_space(16.0);

        let wide = ui.available_width() > 900.0;
        if wide {
            ui::split_columns(ui, 2, |column, index| {
                if index == 0 {
                    quick_access(column, ctx, registry, customize_open);
                } else {
                    dns_card(column, ctx, dns);
                    column.add_space(12.0);
                    system_card(column, ctx);
                }
            });
        } else {
            quick_access(ui, ctx, registry, customize_open);
            ui.add_space(12.0);
            dns_card(ui, ctx, dns);
            ui.add_space(12.0);
            system_card(ui, ctx);
        }
        ui.add_space(12.0);
    });

    if *customize_open {
        customize_window(ui.ctx(), ctx, registry, customize_open);
    }
}

fn greeting(ui: &mut Ui, ctx: &mut ToolCtx) {
    let p = palette();
    let hour = chrono::Local::now().hour();
    let part = if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    };
    let name = crate::util::current_user();
    let name = if name.trim().is_empty() { "there".to_string() } else { name };

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(format!("{part}, {name}"))
                    .font(font(22.0, "semibold"))
                    .color(p.text),
            );
            ui.label(
                RichText::new(chrono::Local::now().format("%A, %d %B %Y").to_string())
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            let mut overlay = ctx.config.overlay.enabled;
            if ui::switch(ui, &mut overlay).changed() {
                ctx.config.overlay.enabled = overlay;
                ctx.toasts.info(if overlay { "Overlay enabled" } else { "Overlay hidden" });
            }
            ui.add_space(6.0);
            ui.label(RichText::new("System overlay").font(font(12.0, "medium")).color(p.muted));
        });
    });
}

fn stat_tiles(ui: &mut Ui, ctx: &mut ToolCtx) {
    let snap = ctx.stats.snapshot();
    let p = palette();
    let disk = snap.disks.iter().find(|d| !d.removable && d.total > 0);

    let tiles: Vec<(&str, &str, String, String, egui::Color32, Option<Vec<f32>>)> = vec![
        (
            "cpu",
            "CPU",
            format!("{:.0}%", snap.cpu_usage),
            format!("{} logical cores", snap.cpu_cores.len()),
            p.accent,
            Some(snap.cpu_history.clone()),
        ),
        (
            "memory-stick",
            "Memory",
            format!("{:.0}%", snap.mem_percent()),
            format!("{} of {}", format_bytes(snap.mem_used), format_bytes(snap.mem_total)),
            p.success,
            None,
        ),
        (
            "hard-drive",
            "Disk",
            disk.map(|d| format!("{:.0}%", crate::util::percent(d.used() as f64, d.total as f64)))
                .unwrap_or_else(|| "-".to_string()),
            disk.map(|d| format!("{} free of {}", format_bytes(d.available), format_bytes(d.total)))
                .unwrap_or_else(|| "No disk detected".to_string()),
            p.warning,
            None,
        ),
        (
            "arrow-down",
            "Download",
            format_rate(snap.rx_rate),
            format!("total {}", format_bytes(snap.nets.iter().map(|n| n.total_rx).sum())),
            p.accent,
            Some(snap.rx_history.clone()),
        ),
        (
            "arrow-up",
            "Upload",
            format_rate(snap.tx_rate),
            format!("total {}", format_bytes(snap.nets.iter().map(|n| n.total_tx).sum())),
            p.warning,
            Some(snap.tx_history.clone()),
        ),
        (
            "thermometer",
            "CPU temp",
            snap.cpu_temp.map(|t| format!("{t:.0} °C")).unwrap_or_else(|| "n/a".to_string()),
            match (&snap.cpu_temp, snap.temp_source.is_empty()) {
                (Some(_), false) => snap.temp_source.clone(),
                (Some(_), true) => "sensor reading".to_string(),
                (None, _) => "no sensor exposed".to_string(),
            },
            p.danger,
            None,
        ),
    ];

    responsive_grid(ui, 210.0, tiles.len(), |ui, index| {
        let (icon, label, value, sub, color, spark) = &tiles[index];
        stat_tile(ui, icon, label, value, sub, *color, spark.as_deref());
    });
}

fn stat_tile(ui: &mut Ui, icon: &str, label: &str, value: &str, sub: &str, color: egui::Color32, spark: Option<&[f32]>) {
    let p = palette();
    ui::card(ui, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            ui.painter().rect_filled(rect, crate::theme::rounding(8), mix(p.card, color, 0.18));
            icons::paint_at(ui, rect.shrink(6.0), icon, color);
            ui.add_space(2.0);
            ui.label(RichText::new(label).font(font(12.0, "medium")).color(p.muted));
        });
        ui.add_space(6.0);
        ui.label(RichText::new(value).font(font(20.0, "semibold")).color(p.text));
        ui.label(RichText::new(sub).font(font(11.0, "medium")).color(p.faint));
        // The graph slot is always reserved so every tile in a row is the
        // same height.
        ui.add_space(6.0);
        match spark {
            Some(values) if values.len() > 1 => {
                ui::sparkline(ui, values, None, color, 26.0);
            }
            _ => {
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
            }
        }
    });
}

fn quick_access(ui: &mut Ui, ctx: &mut ToolCtx, registry: &Registry, customize_open: &mut bool) {
    let p = palette();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Quick access").font(font(15.0, "semibold")).color(p.text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let resp = ui::secondary_button(ui, "Customize");
            if resp.clicked() {
                *customize_open = true;
            }
        });
    });
    ui.add_space(8.0);

    let ids = ctx.config.quick_access.clone();
    if ids.is_empty() {
        ui::card(ui, |ui| {
            ui::empty_state(ui, "pin", "Nothing pinned", "Press Customize to pin your favourite tools here");
        });
        return;
    }

    let entries: Vec<_> = ids.iter().filter_map(|id| registry.info(id)).collect();
    let mut open: Option<String> = None;
    responsive_grid(ui, 210.0, entries.len(), |ui, index| {
        let info = entries[index];
        let resp = ui::card_response(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                ui.painter().rect_filled(rect, crate::theme::rounding(8), p.accent_softest());
                icons::paint_at(ui, rect.shrink(6.0), info.icon, p.accent);
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(info.name).font(font(13.0, "semibold")).color(p.text));
                    ui.label(
                        RichText::new(truncate_middle(info.description, 34))
                            .font(font(11.0, "medium"))
                            .color(p.muted),
                    );
                });
            });
        })
        .interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            open = Some(info.id.to_string());
        }
    });
    if let Some(id) = open {
        ctx.nav.open_tool = Some(id);
    }
}

fn dns_card(ui: &mut Ui, ctx: &mut ToolCtx, dns: &mut DnsQuickState) {
    let p = palette();
    ui::card(ui, |ui| {
        ui.horizontal(|ui| {
            icons::show(ui, "network", 16.0, p.accent);
            ui.add_space(2.0);
            ui.label(RichText::new("DNS quick switch").font(font(14.0, "semibold")).color(p.text));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui::badge(
                    ui,
                    if dns.servers.is_empty() { "Automatic" } else { "Custom" },
                    if dns.servers.is_empty() { p.muted } else { p.success },
                );
            });
        });
        ui.add_space(8.0);

        ui.label(RichText::new("Current servers").font(font(11.0, "medium")).color(p.faint));
        ui.label(
            RichText::new(if dns.servers.is_empty() {
                "Provided by DHCP".to_string()
            } else {
                dns.servers.join(", ")
            })
            .font(crate::theme::mono(12.0))
            .color(p.text),
        );
        ui.add_space(10.0);

        ui.label(RichText::new("Saved profile").font(font(11.0, "medium")).color(p.faint));
        let profiles = ctx.config.dns.profiles.clone();
        let selected_id = dns
            .selected
            .clone()
            .or_else(|| ctx.config.dns.last_profile.clone())
            .or_else(|| profiles.first().map(|p| p.id.clone()));
        dns.selected = selected_id.clone();

        let selected_name = profiles
            .iter()
            .find(|p| Some(&p.id) == selected_id.as_ref())
            .map(|p| format!("{}  ({})", p.name, p.primary))
            .unwrap_or_else(|| "Select a profile".to_string());

        egui::ComboBox::from_id_salt("dns_quick_profile")
            .selected_text(selected_name)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for profile in &profiles {
                    let text = format!("{}  ({})", profile.name, profile.primary);
                    ui.selectable_value(&mut dns.selected, Some(profile.id.clone()), text);
                }
            });
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            let busy = dns.apply_job.is_running();
            let connect = ui::primary_button(ui, if busy { "Applying..." } else { "Connect" });
            if connect.clicked() && !busy {
                if let Some(profile) = profiles.iter().find(|p| Some(&p.id) == dns.selected.as_ref()).cloned() {
                    ctx.config.dns.last_profile = Some(profile.id.clone());
                    let egui_ctx = ctx.egui.clone();
                    dns.apply_job = Job::spawn(&egui_ctx, move || dns::apply_profile(&profile, &[]));
                } else {
                    ctx.toasts.warning("Select a DNS profile first");
                }
            }
            ui.add_space(6.0);
            let flush_busy = dns.flush_job.is_running();
            let flush = ui::secondary_button(ui, if flush_busy { "Flushing..." } else { "Flush DNS" });
            if flush.clicked() && !flush_busy {
                let egui_ctx = ctx.egui.clone();
                dns.flush_job = Job::spawn(&egui_ctx, dns::flush);
            }
        });

        if let Some((ok, message)) = &dns.status {
            ui.add_space(8.0);
            ui.label(
                RichText::new(message)
                    .font(font(12.0, "medium"))
                    .color(if *ok { p.success } else { p.danger }),
            );
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("{} active adapter(s)", dns.adapters))
                .font(font(11.0, "medium"))
                .color(p.faint),
        );
    });
}

fn system_card(ui: &mut Ui, ctx: &mut ToolCtx) {
    let p = palette();
    let snap = ctx.stats.snapshot();
    ui::card(ui, |ui| {
        ui.horizontal(|ui| {
            icons::show(ui, "monitor", 16.0, p.accent);
            ui.add_space(2.0);
            ui.label(RichText::new("System").font(font(14.0, "semibold")).color(p.text));
        });
        ui.add_space(8.0);
        ui::kv_row(ui, "Host", &snap.host_name);
        ui::kv_row(ui, "Operating system", &truncate_middle(&snap.os_name, 34));
        ui::kv_row(ui, "Processor", &truncate_middle(&snap.cpu_brand, 34));
        ui::kv_row(ui, "Uptime", &format_duration(snap.uptime));
        ui::kv_row(ui, "Processes", &snap.process_count.to_string());
        ui::kv_row(ui, "Swap", &format!("{} / {}", format_bytes(snap.swap_used), format_bytes(snap.swap_total)));
    });
}

fn customize_window(egui_ctx: &egui::Context, ctx: &mut ToolCtx, registry: &Registry, open: &mut bool) {
    let p = palette();
    let mut changed = false;
    egui::Window::new("Customize quick access")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .open(open)
        .show(egui_ctx, |ui| {
            ui.set_min_size(Vec2::new(420.0, 420.0));
            ui.label(RichText::new("Pick the tools that appear on your dashboard.").color(p.muted));
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .id_salt("customize_scroll")
                .max_height(360.0)
                .show(ui, |ui| {
                    for tab in [Tab::System, Tab::Network, Tab::Files, Tab::Developer, Tab::Gaming, Tab::More] {
                        ui::section_label(ui, tab.title());
                        for index in registry.by_tab(tab) {
                            let info = registry.entries()[index].info;
                            let mut pinned = ctx.config.quick_access.iter().any(|id| id == info.id);
                            ui.horizontal(|ui| {
                                icons::show(ui, info.icon, 15.0, p.muted);
                                ui.add_space(4.0);
                                if ui.checkbox(&mut pinned, info.name).changed() {
                                    ctx.config.toggle_quick_access(info.id);
                                    changed = true;
                                }
                            });
                        }
                    }
                });
        });
    if changed {
        ctx.toasts.success("Quick access updated");
    }
}

/// Lay out `count` items in as many columns as the width allows.
///
/// Every item gets the same width, and the items of a row grow to the height
/// of the tallest one so the tiles look symmetric. The row spacing is zeroed
/// while the columns are placed, otherwise the default item spacing is added
/// on top of the gap and the row overflows the content area.
pub fn responsive_grid(ui: &mut Ui, min_width: f32, count: usize, mut add: impl FnMut(&mut Ui, usize)) {
    if count == 0 {
        return;
    }
    let total = ui.available_width();
    let cols = ((total / min_width).floor() as usize).clamp(1, count);
    let gap = 10.0;
    let width = ((total - gap * (cols as f32 - 1.0)) / cols as f32).max(40.0);
    let rows = count.div_ceil(cols);

    let key = ui.id().with("responsive_grid");
    let previous: Vec<f32> = ui.ctx().data(|d| d.get_temp::<Vec<f32>>(key)).unwrap_or_default();
    let mut heights: Vec<f32> = Vec::with_capacity(rows);

    let spacing = ui.spacing().item_spacing;
    let mut index = 0;
    let mut row = 0;
    while index < count {
        let row_height = previous.get(row).copied().unwrap_or(0.0);
        let mut tallest = 0.0f32;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for column in 0..cols {
                if index >= count {
                    break;
                }
                let used = ui
                    .allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing = spacing;
                        ui::set_min_height(row_height);
                        add(ui, index);
                        ui::set_min_height(0.0);
                        ui.min_rect().height()
                    })
                    .inner;
                tallest = tallest.max(used);
                if column + 1 < cols {
                    ui.add_space(gap);
                }
                index += 1;
            }
        });
        heights.push(tallest);
        ui.add_space(gap);
        row += 1;
    }
    ui.ctx().data_mut(|d| d.insert_temp(key, heights));
}

use chrono::Timelike;
