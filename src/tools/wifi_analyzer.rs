//! Wi-Fi Analyzer tool.
//!
//! Reads the nearby networks by running `netsh wlan show networks mode=bssid`
//! and `netsh wlan show interfaces` on a background job, parses the output and
//! draws a channel usage chart so a free channel can be picked.

#[cfg(windows)]
use std::collections::HashMap;

use egui::{Align2, Color32, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};

use crate::registry::Registry;
use crate::theme::{self, mix, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const CHANNELS_24: [u16; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
const CHANNELS_5: [u16; 25] = [
    36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165,
];

// ----------------------------------------------------------------------- data

#[derive(Clone, Default)]
struct Network {
    ssid: String,
    bssid: String,
    signal: u8,
    channel: u16,
    band: &'static str,
    security: String,
    radio: String,
}

#[derive(Clone, Default)]
struct Interface {
    name: String,
    description: String,
    state: String,
    ssid: String,
    bssid: String,
    radio: String,
    auth: String,
    cipher: String,
    channel: u16,
    receive_rate: String,
    transmit_rate: String,
    signal: u8,
    profile: String,
}

#[derive(Clone, Default)]
struct Scan {
    networks: Vec<Network>,
    iface: Option<Interface>,
    error: Option<String>,
    scanned_at: String,
}

// ----------------------------------------------------------------------- tool

pub struct WifiAnalyzer {
    job: Job<Scan>,
    scan: Option<Scan>,
    requested: bool,
    last_error: Option<String>,
}

impl Default for WifiAnalyzer {
    fn default() -> Self {
        Self { job: Job::default(), scan: None, requested: false, last_error: None }
    }
}

impl WifiAnalyzer {
    fn rescan(&mut self, ctx: &egui::Context) {
        self.requested = true;
        self.job = Job::spawn(ctx, scan);
    }

    fn connected_card(&mut self, ui: &mut Ui) {
        let p = palette();
        let Some(scan) = self.scan.clone() else { return };
        ui::card(ui, |ui| {
            ui::card_title(ui, "Connected network");
            ui.add_space(6.0);
            let Some(iface) = scan.iface.clone() else {
                ui::empty_state(
                    ui,
                    "wifi",
                    "No wireless interface reported",
                    "The scan did not find a Wi-Fi adapter.",
                );
                return;
            };
            if iface.state.to_lowercase().contains("disconnect") {
                ui.label(
                    RichText::new(format!("{} is not connected to a network.", iface.name))
                        .font(theme::font(12.0, "medium"))
                        .color(p.warning),
                );
                ui.add_space(4.0);
            }
            ui::kv_row(ui, "Adapter", &iface.name);
            ui::kv_row(ui, "Description", &iface.description);
            ui::kv_row(ui, "SSID", &or_dash(&iface.ssid));
            ui::kv_row_mono(ui, "BSSID", &or_dash(&iface.bssid));
            ui::kv_row(ui, "Band", band_of(iface.channel));
            ui::kv_row(ui, "Channel", &iface.channel.to_string());
            ui::kv_row(ui, "Signal", &format!("{}%", iface.signal));
            ui::kv_row(ui, "Receive rate", &or_dash(&iface.receive_rate));
            ui::kv_row(ui, "Transmit rate", &or_dash(&iface.transmit_rate));
            ui::kv_row(ui, "Security", &security_text(&iface.auth, &iface.cipher));
            ui::kv_row(ui, "Radio type", &or_dash(&iface.radio));
            ui::kv_row(ui, "Profile", &or_dash(&iface.profile));
        });
    }

    fn chart_card(&mut self, ui: &mut Ui) {
        let Some(scan) = self.scan.clone() else { return };
        let current = scan.iface.as_ref().map(|i| i.channel).unwrap_or(0);
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Channel usage");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !scan.scanned_at.is_empty() {
                        ui.label(
                            RichText::new(format!("scanned at {}", scan.scanned_at))
                                .font(theme::font(11.0, "medium"))
                                .color(palette().faint),
                        );
                    }
                });
            });
            ui.add_space(8.0);
            ui::section_label(ui, "2.4 GHz");
            channel_chart(ui, &scan.networks, &CHANNELS_24, current);
            ui.add_space(8.0);
            ui::section_label(ui, "5 GHz");
            channel_chart(ui, &scan.networks, &CHANNELS_5, current);
            ui.add_space(8.0);
            let free_24 = recommend(&scan.networks, &CHANNELS_24, &[1, 6, 11]);
            let free_5 = recommend(&scan.networks, &CHANNELS_5, &[]);
            ui.horizontal_wrapped(|ui| {
                ui::badge(ui, "free", palette().success);
                ui.label(
                    RichText::new(format!(
                        "Suggested 2.4 GHz channel: {}   Suggested 5 GHz channel: {}",
                        free_24.map(|c| c.to_string()).unwrap_or_else(|| "-".to_string()),
                        free_5.map(|c| c.to_string()).unwrap_or_else(|| "-".to_string())
                    ))
                    .font(theme::font(12.0, "medium"))
                    .color(palette().muted),
                );
            });
        });
    }

    fn networks_card(&mut self, ui: &mut Ui) {
        let p = palette();
        let Some(scan) = self.scan.clone() else { return };
        ui::card_flush(ui, |ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
                ui::card_title(ui, "Visible networks");
                ui.add_space(6.0);
                if scan.networks.is_empty() {
                    ui::empty_state(
                        ui,
                        "wifi",
                        "No networks found",
                        "Press Rescan to read the nearby wireless networks.",
                    );
                    return;
                }

                let mut networks = scan.networks.clone();
                networks.sort_by(|a, b| b.signal.cmp(&a.signal));

                let cols = [
                    Col { title: "SSID", weight: 2.2 },
                    Col { title: "BSSID", weight: 2.0 },
                    Col { title: "SIGNAL", weight: 1.0 },
                    Col { title: "CHANNEL", weight: 0.9 },
                    Col { title: "BAND", weight: 1.0 },
                    Col { title: "SECURITY", weight: 1.8 },
                ];
                table_header(ui, &cols);
                egui::ScrollArea::vertical()
                    .id_salt("wifi_networks")
                    .max_height(320.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for net in networks.iter() {
                            let signal_color = signal_color(net.signal);
                            let cells = vec![
                                Cell::new(or_dash(&net.ssid), p.text),
                                Cell::new(or_dash(&net.bssid), p.muted).mono(),
                                Cell::new(format!("{}%", net.signal), signal_color).mono(),
                                Cell::new(net.channel.to_string(), p.text).mono(),
                                Cell::new(
                                    if net.radio.is_empty() {
                                        net.band.to_string()
                                    } else {
                                        format!("{} ({})", net.band, net.radio)
                                    },
                                    p.muted,
                                ),
                                Cell::new(or_dash(&net.security), p.muted),
                            ];
                            table_row(ui, &cols, &cells, None);
                        }
                    });
            });
        });
    }
}

impl Tool for WifiAnalyzer {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("wifi-analyzer", "Wi-Fi Analyzer", "Scan nearby networks and channel usage", "wifi", Tab::Network)
            .with_keywords(&["wireless", "ssid", "signal", "channels"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if !self.requested {
            self.rescan(ctx.egui);
        }
        if let Some(scan) = self.job.poll() {
            if let Some(error) = scan.error.clone() {
                self.last_error = Some(error.clone());
                ctx.toasts.error(error);
            } else {
                self.last_error = None;
                ctx.toasts.success(format!("{} network(s) found", scan.networks.len()));
            }
            self.scan = Some(scan);
        }

        ui::scroll_area(ui, "wifi_analyzer_scroll", |ui| {
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::card_title(ui, "Wireless adapter");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.job.is_running() {
                            ui::badge(ui, "scanning", palette().accent);
                        } else if ui::primary_button(ui, "Rescan").clicked() {
                            self.rescan(ctx.egui);
                        }
                    });
                });
                if let Some(error) = self.last_error.clone() {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        crate::icons::show(ui, "alert-circle", 15.0, palette().danger);
                        ui.label(RichText::new(error).color(palette().danger));
                    });
                }
            });
            ui.add_space(10.0);
            self.connected_card(ui);
            ui.add_space(10.0);
            self.chart_card(ui);
            ui.add_space(10.0);
            self.networks_card(ui);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(WifiAnalyzer::default()));
}

// --------------------------------------------------------------------- table

struct Col {
    title: &'static str,
    weight: f32,
}

struct Cell {
    text: String,
    color: Color32,
    mono: bool,
}

impl Cell {
    fn new(text: impl Into<String>, color: Color32) -> Self {
        Self { text: text.into(), color, mono: false }
    }

    fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

fn column_widths(ui: &Ui, cols: &[Col]) -> Vec<f32> {
    let total: f32 = cols.iter().map(|c| c.weight).sum::<f32>().max(1.0);
    let available = (ui.available_width() - 12.0).max(180.0);
    cols.iter().map(|c| available * c.weight / total).collect()
}

fn table_header(ui: &mut Ui, cols: &[Col]) {
    let p = palette();
    let widths = column_widths(ui, cols);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    let mut x = rect.left() + 6.0;
    for (col, width) in cols.iter().zip(widths.iter()) {
        ui.painter().text(
            Pos2::new(x, rect.center().y),
            Align2::LEFT_CENTER,
            col.title,
            theme::font(11.0, "semibold"),
            p.faint,
        );
        x += width;
    }
    ui.painter().line_segment(
        [Pos2::new(rect.left(), rect.bottom()), Pos2::new(rect.right(), rect.bottom())],
        Stroke::new(1.0_f32, p.border_soft()),
    );
}

fn table_row(ui: &mut Ui, cols: &[Col], cells: &[Cell], background: Option<Color32>) {
    let p = palette();
    let widths = column_widths(ui, cols);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    let background = background.or_else(|| {
        if response.hovered() {
            Some(p.card_hover)
        } else {
            None
        }
    });
    if let Some(color) = background {
        ui.painter().rect_filled(rect, theme::rounding(4), color);
    }
    let mut x = rect.left() + 6.0;
    for (index, width) in widths.iter().enumerate() {
        if let Some(cell) = cells.get(index) {
            let max_chars = ((width - 8.0) / 7.2).max(4.0) as usize;
            let text = crate::util::truncate_middle(&cell.text, max_chars);
            let font = if cell.mono { theme::mono(12.0) } else { theme::font(12.0, "medium") };
            ui.painter().text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, font, cell.color);
        }
        x += width;
    }
}

// --------------------------------------------------------------------- chart

fn channel_chart(ui: &mut Ui, networks: &[Network], channels: &[u16], current: u16) {
    let p = palette();
    let height = 120.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());

    let counts: Vec<usize> = channels
        .iter()
        .map(|channel| networks.iter().filter(|n| n.channel == *channel).count())
        .collect();
    let max_count = counts.iter().copied().max().unwrap_or(1).max(1) as f32;

    let n = channels.len() as f32;
    let gap = if n > 20.0 { 2.0 } else { 4.0 };
    let bar_width = ((rect.width() - gap * (n - 1.0)) / n).max(2.0);
    let base = rect.bottom() - 16.0;
    let top = rect.top() + 6.0;

    ui.painter()
        .line_segment([Pos2::new(rect.left(), base), Pos2::new(rect.right(), base)], Stroke::new(1.0_f32, p.border_soft()));

    for (index, channel) in channels.iter().enumerate() {
        let count = counts[index];
        let x = rect.left() + index as f32 * (bar_width + gap);
        let bar_height = if count == 0 {
            2.0
        } else {
            ((base - top) * (count as f32 / max_count)).max(6.0)
        };
        let color = if count == 0 {
            mix(p.card, p.success, 0.55)
        } else if count == 1 {
            p.accent
        } else if count == 2 {
            p.warning
        } else {
            p.danger
        };
        let bar = Rect::from_min_max(Pos2::new(x, base - bar_height), Pos2::new(x + bar_width, base));
        ui.painter().rect_filled(bar, theme::rounding(2), color);

        if *channel == current {
            ui.painter().circle_filled(Pos2::new(x + bar_width / 2.0, base - bar_height - 6.0), 2.5, p.accent);
        }

        let show_label = bar_width >= 12.0 || index % 2 == 0;
        if show_label {
            let label_color = if *channel == current { p.accent } else { p.faint };
            ui.painter().text(
                Pos2::new(x + bar_width / 2.0, base + 9.0),
                Align2::CENTER_CENTER,
                channel.to_string(),
                theme::mono(10.0),
                label_color,
            );
        }
    }
}

fn recommend(networks: &[Network], channels: &[u16], preferred: &[u16]) -> Option<u16> {
    let candidates: Vec<u16> = if preferred.is_empty() {
        channels.to_vec()
    } else {
        preferred.to_vec()
    };
    let mut best: Option<(u16, usize)> = None;
    for channel in candidates {
        let count = networks.iter().filter(|n| n.channel == channel).count();
        match best {
            Some((_, best_count)) if best_count <= count => {}
            _ => best = Some((channel, count)),
        }
    }
    best.map(|(channel, _)| channel)
}

// ------------------------------------------------------------------ scanning

fn scan() -> Scan {
    let scanned_at = chrono::Local::now().format("%H:%M:%S").to_string();
    match collect() {
        Ok((networks_text, interfaces_text)) => Scan {
            networks: parse_networks(&networks_text),
            iface: parse_interface(&interfaces_text),
            error: None,
            scanned_at,
        },
        Err(e) => Scan { networks: Vec::new(), iface: None, error: Some(e), scanned_at },
    }
}

#[cfg(windows)]
fn collect() -> Result<(String, String), String> {
    let networks = run_command("netsh", &["wlan", "show", "networks", "mode=bssid"])?;
    let interfaces = run_command("netsh", &["wlan", "show", "interfaces"]).unwrap_or_default();
    Ok((networks, interfaces))
}

#[cfg(not(windows))]
fn collect() -> Result<(String, String), String> {
    let networks = run_command(
        "nmcli",
        &["-t", "-f", "SSID,BSSID,CHAN,SIGNAL,SECURITY", "dev", "wifi", "list"],
    )?;
    Ok((networks, String::new()))
}

fn run_command(program: &str, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            return Err(format!("{program} reported an error"));
        }
        return Err(stderr);
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

// ------------------------------------------------------------------ parsing

#[cfg(windows)]
fn parse_networks(text: &str) -> Vec<Network> {
    let mut out: Vec<Network> = Vec::new();
    let mut security: HashMap<String, String> = HashMap::new();
    let mut ssid = String::new();
    let mut auth = String::new();
    let mut cipher = String::new();
    let mut current: Option<Network> = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = split_kv(line) else { continue };
        let key = key.trim().to_lowercase();
        let value = value.trim().to_string();

        if key.starts_with("ssid") {
            if let Some(net) = current.take() {
                out.push(net);
            }
            ssid = value;
            auth.clear();
            cipher.clear();
        } else if key.starts_with("bssid") {
            if let Some(net) = current.take() {
                out.push(net);
            }
            current = Some(Network {
                ssid: ssid.clone(),
                bssid: value,
                signal: 0,
                channel: 0,
                band: "unknown",
                security: String::new(),
                radio: String::new(),
            });
        } else if key.contains("signal") {
            if let Some(net) = current.as_mut() {
                net.signal = parse_percent(&value);
            }
        } else if key.starts_with("channel") {
            if let Some(net) = current.as_mut() {
                net.channel = value.parse().unwrap_or(0);
            }
        } else if key.contains("radio") {
            if let Some(net) = current.as_mut() {
                net.radio = value;
            }
        } else if key.contains("authentication") {
            auth = value;
            security.insert(ssid.clone(), security_text(&auth, &cipher));
        } else if key.contains("encryption") {
            cipher = value;
            security.insert(ssid.clone(), security_text(&auth, &cipher));
        }
    }
    if let Some(net) = current.take() {
        out.push(net);
    }

    for net in out.iter_mut() {
        net.band = band_of(net.channel);
        if net.security.is_empty() {
            if let Some(value) = security.get(&net.ssid) {
                net.security = value.clone();
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn parse_networks(text: &str) -> Vec<Network> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let fields = split_nmcli(line);
        if fields.len() < 5 {
            continue;
        }
        let channel: u16 = fields[2].parse().unwrap_or(0);
        out.push(Network {
            ssid: fields[0].clone(),
            bssid: fields[1].clone(),
            signal: fields[3].parse().unwrap_or(0),
            channel,
            band: band_of(channel),
            security: fields[4].clone(),
            radio: String::new(),
        });
    }
    out
}

#[cfg(windows)]
fn parse_interface(text: &str) -> Option<Interface> {
    let mut blocks: Vec<HashMap<String, String>> = Vec::new();
    let mut current: HashMap<String, String> = HashMap::new();

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = split_kv(line) else { continue };
        let key = key.trim().to_lowercase();
        let value = value.trim().to_string();
        if key == "name" && current.contains_key("name") {
            blocks.push(std::mem::take(&mut current));
        }
        current.insert(key, value);
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    let chosen = blocks
        .iter()
        .find(|block| block.get("state").map(|s| s.to_lowercase().contains("connected")).unwrap_or(false))
        .or_else(|| blocks.first())?;

    let get = |key: &str| chosen.get(key).cloned().unwrap_or_default();
    Some(Interface {
        name: get("name"),
        description: get("description"),
        state: get("state"),
        ssid: get("ssid"),
        bssid: get("bssid"),
        radio: get("radio type"),
        auth: get("authentication"),
        cipher: get("cipher"),
        channel: get("channel").parse().unwrap_or(0),
        receive_rate: get("receive rate (mbps)"),
        transmit_rate: get("transmit rate (mbps)"),
        signal: parse_percent(&get("signal")),
        profile: get("profile"),
    })
}

#[cfg(not(windows))]
fn parse_interface(_text: &str) -> Option<Interface> {
    None
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let index = line.find(':')?;
    Some((&line[..index], &line[index + 1..]))
}

#[cfg(not(windows))]
fn split_nmcli(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if c == ':' {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    out.push(current);
    out
}

fn parse_percent(value: &str) -> u8 {
    let digits: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn band_of(channel: u16) -> &'static str {
    match channel {
        0 => "unknown",
        1..=14 => "2.4 GHz",
        32..=177 => "5 GHz",
        _ => "6 GHz",
    }
}

fn security_text(auth: &str, cipher: &str) -> String {
    match (auth.trim().is_empty(), cipher.trim().is_empty()) {
        (false, false) => format!("{auth} / {cipher}"),
        (false, true) => auth.to_string(),
        (true, false) => cipher.to_string(),
        (true, true) => "Open".to_string(),
    }
}

fn or_dash(value: &str) -> String {
    if value.trim().is_empty() {
        "-".to_string()
    } else {
        value.to_string()
    }
}

fn signal_color(signal: u8) -> Color32 {
    let p = palette();
    if signal >= 70 {
        p.success
    } else if signal >= 40 {
        p.warning
    } else {
        p.danger
    }
}
