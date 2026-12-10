//! Ping tool.
//!
//! Sends ICMP echo requests on a background thread and streams every reply
//! back to the UI through a [`Channel`], so the window never blocks.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align2, Color32, Key, Pos2, RichText, Sense, Stroke, TextEdit, Ui, Vec2};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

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

// ----------------------------------------------------------------------- icmp

/// Send a single echo request with a configurable payload size.
///
/// The shared `icmp::ping` helper always uses a 32 byte payload, so the tool
/// keeps its own variant of the call to honour the size the user picked.
#[cfg(windows)]
fn ping_sized(ip: Ipv4Addr, ttl: u8, timeout_ms: u32, size: u32) -> Result<crate::icmp::IcmpReply, String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION,
    };

    let payload_len = size.clamp(8, 60_000) as usize;
    let payload = vec![0u8; payload_len];

    unsafe {
        let handle = IcmpCreateFile().map_err(|e| format!("cannot open the ICMP handle: {e}"))?;
        let options = IP_OPTION_INFORMATION {
            Ttl: ttl,
            Tos: 0,
            Flags: 0,
            OptionsSize: 0,
            OptionsData: std::ptr::null_mut(),
        };
        let mut buffer = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + payload_len + 64];
        let count = IcmpSendEcho(
            handle,
            u32::from_ne_bytes(ip.octets()),
            payload.as_ptr() as *const core::ffi::c_void,
            payload.len() as u16,
            Some(&options as *const IP_OPTION_INFORMATION),
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            buffer.len() as u32,
            timeout_ms,
        );
        if count == 0 {
            let _ = IcmpCloseHandle(handle);
            return Err("request timed out".to_string());
        }
        let reply = std::ptr::read_unaligned(buffer.as_ptr() as *const ICMP_ECHO_REPLY);
        let _ = IcmpCloseHandle(handle);
        Ok(crate::icmp::IcmpReply {
            from: Ipv4Addr::from(reply.Address.to_ne_bytes()),
            rtt_ms: reply.RoundTripTime,
            ttl: reply.Options.Ttl,
            status: reply.Status,
        })
    }
}

#[cfg(not(windows))]
fn ping_sized(ip: Ipv4Addr, ttl: u8, timeout_ms: u32, _size: u32) -> Result<crate::icmp::IcmpReply, String> {
    crate::icmp::ping(ip, ttl, timeout_ms)
}

// -------------------------------------------------------------------- message

#[derive(Clone)]
struct PingRow {
    seq: u32,
    from: String,
    size: u32,
    ttl: Option<u8>,
    rtt_ms: Option<u32>,
    status: String,
    ok: bool,
}

enum Msg {
    Resolved(String),
    Row(PingRow),
    Error(String),
    Finished(String),
}

struct Stats {
    sent: u32,
    received: u32,
    loss: f32,
    min: Option<f32>,
    avg: Option<f32>,
    max: Option<f32>,
    jitter: Option<f32>,
}

// ----------------------------------------------------------------------- tool

pub struct PingTool {
    host: String,
    count: u32,
    continuous: bool,
    size: u32,
    timeout_ms: u32,
    interval_ms: u32,
    rows: Vec<PingRow>,
    rtts: Vec<f32>,
    channel: Option<Channel<Msg>>,
    cancel: Arc<AtomicBool>,
    running: bool,
    target: String,
    note: String,
    error: Option<String>,
    sent: u32,
    received: u32,
}

impl Default for PingTool {
    fn default() -> Self {
        Self {
            host: String::new(),
            count: 4,
            continuous: false,
            size: 32,
            timeout_ms: 1000,
            interval_ms: 1000,
            rows: Vec::new(),
            rtts: Vec::new(),
            channel: None,
            cancel: Arc::new(AtomicBool::new(false)),
            running: false,
            target: String::new(),
            note: String::new(),
            error: None,
            sent: 0,
            received: 0,
        }
    }
}

impl PingTool {
    fn reset(&mut self) {
        self.rows.clear();
        self.rtts.clear();
        self.sent = 0;
        self.received = 0;
        self.error = None;
        self.target.clear();
        self.note.clear();
    }

    fn start(&mut self, ctx: &egui::Context) {
        let host = self.host.trim().to_string();
        if host.is_empty() {
            self.error = Some("Enter a host name or an IPv4 address first.".to_string());
            return;
        }
        self.reset();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let (tx, channel) = Channel::new();
        self.channel = Some(channel);
        self.running = true;

        let count = self.count.max(1);
        let continuous = self.continuous;
        let size = self.size;
        let timeout_ms = self.timeout_ms;
        let interval_ms = self.interval_ms;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            run(host, tx, cancel, count, continuous, size, timeout_ms, interval_ms, ctx);
        });
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.note = "stopping...".to_string();
    }

    fn handle(&mut self, msg: Msg, toasts: &mut crate::tool::Toasts) {
        match msg {
            Msg::Resolved(text) => self.target = text,
            Msg::Row(row) => {
                self.sent += 1;
                if row.ok {
                    self.received += 1;
                    if let Some(ms) = row.rtt_ms {
                        self.rtts.push(ms as f32);
                        if self.rtts.len() > 240 {
                            self.rtts.remove(0);
                        }
                    }
                }
                self.rows.push(row);
                if self.rows.len() > 400 {
                    self.rows.remove(0);
                }
            }
            Msg::Error(text) => {
                self.error = Some(text.clone());
                toasts.error(text);
            }
            Msg::Finished(text) => {
                self.running = false;
                self.note = text;
            }
        }
    }

    fn stats(&self) -> Stats {
        let sent = self.sent;
        let received = self.received;
        let loss = if sent == 0 {
            0.0
        } else {
            ((sent - received.min(sent)) as f32 / sent as f32) * 100.0
        };
        let (min, avg, max, jitter) = if self.rtts.is_empty() {
            (None, None, None, None)
        } else {
            let mut min = f32::MAX;
            let mut max = f32::MIN;
            let mut sum = 0.0f32;
            for value in &self.rtts {
                min = min.min(*value);
                max = max.max(*value);
                sum += *value;
            }
            let avg = sum / self.rtts.len() as f32;
            let jitter = if self.rtts.len() > 1 {
                let mut total = 0.0f32;
                for pair in self.rtts.windows(2) {
                    total += (pair[1] - pair[0]).abs();
                }
                Some(total / (self.rtts.len() - 1) as f32)
            } else {
                Some(0.0)
            };
            (Some(min), Some(avg), Some(max), jitter)
        };
        Stats { sent, received, loss, min, avg, max, jitter }
    }

    fn controls(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui::card_title(ui, "Target");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 190.0).max(140.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.host)
                        .hint_text("host name or IPv4 address, for example example.com or 1.1.1.1")
                        .desired_width(width),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if self.running {
                    if ui::danger_button(ui, "Stop").clicked() {
                        self.stop();
                    }
                } else if ui::primary_button(ui, "Start").clicked() || enter {
                    self.start(ctx.egui);
                }
                if ui::secondary_button(ui, "Clear").clicked() && !self.running {
                    self.reset();
                }
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                num_field(ui, "Count", &mut self.count, 1, 1000, " packets");
                num_field(ui, "Packet size", &mut self.size, 8, 60_000, " bytes");
                num_field(ui, "Timeout", &mut self.timeout_ms, 100, 10_000, " ms");
                num_field(ui, "Interval", &mut self.interval_ms, 100, 10_000, " ms");
            });

            ui.add_space(4.0);
            ui::switch_row(ui, "Continuous", "Keep pinging until you press Stop", &mut self.continuous);

            if let Some(error) = self.error.clone() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    crate::icons::show(ui, "alert-circle", 15.0, palette().danger);
                    ui.label(RichText::new(error).color(palette().danger));
                });
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if self.running {
                    ui::badge(ui, "running", palette().accent);
                } else if !self.note.is_empty() {
                    ui::badge(ui, &self.note, palette().muted);
                }
                if !self.target.is_empty() {
                    ui.label(RichText::new(&self.target).font(theme::mono(12.0)).color(palette().muted));
                }
            });
        });
    }

    fn summary(&mut self, ui: &mut Ui) {
        let stats = self.stats();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Latency");
            ui.add_space(6.0);
            ui::sparkline(ui, &self.rtts, None, palette().accent, 90.0);
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                stat_tile(ui, "Sent", &stats.sent.to_string(), palette().text);
                stat_tile(ui, "Received", &stats.received.to_string(), palette().text);
                let loss_color = if stats.loss > 0.0 { palette().danger } else { palette().success };
                stat_tile(ui, "Loss", &format!("{:.0}%", stats.loss), loss_color);
                stat_tile(ui, "Min", &format_ms(stats.min), palette().text);
                stat_tile(ui, "Avg", &format_ms(stats.avg), palette().text);
                stat_tile(ui, "Max", &format_ms(stats.max), palette().text);
                stat_tile(ui, "Jitter", &format_ms(stats.jitter), palette().text);
            });
        });
    }

    fn results(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card_flush(ui, |ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
                ui::card_title(ui, "Replies");
                ui.add_space(6.0);
                if self.rows.is_empty() {
                    ui::empty_state(ui, "signal", "No replies yet", "Start a ping to measure latency and packet loss.");
                    return;
                }
                let cols = [
                    Col { title: "SEQ", weight: 0.8 },
                    Col { title: "SOURCE IP", weight: 1.6 },
                    Col { title: "SIZE", weight: 0.9 },
                    Col { title: "TTL", weight: 0.7 },
                    Col { title: "RTT", weight: 1.1 },
                    Col { title: "STATUS", weight: 2.2 },
                ];
                table_header(ui, &cols);
                egui::ScrollArea::vertical()
                    .id_salt("ping_rows")
                    .max_height(260.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for row in self.rows.iter().rev() {
                            let color = if row.ok { p.text } else { p.danger };
                            let cells = vec![
                                Cell::new(row.seq.to_string(), p.muted).mono(),
                                Cell::new(row.from.clone(), color).mono(),
                                Cell::new(format!("{} B", row.size), p.muted).mono(),
                                Cell::new(row.ttl.map(|t| t.to_string()).unwrap_or_else(|| "-".to_string()), p.muted).mono(),
                                Cell::new(
                                    row.rtt_ms.map(|ms| format!("{ms} ms")).unwrap_or_else(|| "-".to_string()),
                                    if row.ok { p.success } else { p.danger },
                                )
                                .mono(),
                                Cell::new(row.status.clone(), if row.ok { p.muted } else { p.danger }),
                            ];
                            table_row(ui, &cols, &cells, None);
                        }
                    });
            });
        });
    }
}

impl Tool for PingTool {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("ping", "Ping", "Measure latency and packet loss to a host", "signal", Tab::Network)
            .with_keywords(&["icmp", "latency", "packet loss"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let mut messages = Vec::new();
        let mut finished = false;
        if let Some(channel) = self.channel.as_mut() {
            messages = channel.drain();
            finished = channel.is_finished();
        }
        for msg in messages {
            self.handle(msg, ctx.toasts);
        }
        if finished {
            self.channel = None;
            self.running = false;
        }

        ui::scroll_area(ui, "ping_scroll", |ui| {
            self.controls(ui, ctx);
            ui.add_space(10.0);
            self.summary(ui);
            ui.add_space(10.0);
            self.results(ui);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(PingTool::default()));
}

// ------------------------------------------------------------------- helpers

fn format_ms(value: Option<f32>) -> String {
    match value {
        Some(ms) => format!("{ms:.1} ms"),
        None => "-".to_string(),
    }
}

fn num_field(ui: &mut Ui, label: &str, value: &mut u32, min: u32, max: u32, suffix: &str) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).font(theme::font(11.0, "medium")).color(palette().muted));
        ui.add(egui::DragValue::new(value).range(min..=max).speed(1.0).suffix(suffix));
    });
}

fn stat_tile(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.label(RichText::new(value).font(theme::font(16.0, "semibold")).color(color));
        ui.label(RichText::new(label).font(theme::font(11.0, "medium")).color(palette().faint));
    });
    ui.add_space(14.0);
}

// --------------------------------------------------------------------- worker

#[allow(clippy::too_many_arguments)]
fn run(
    host: String,
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
    count: u32,
    continuous: bool,
    size: u32,
    timeout_ms: u32,
    interval_ms: u32,
    ctx: egui::Context,
) {
    let ip = match crate::icmp::resolve_v4(&host) {
        Ok(ip) => ip,
        Err(e) => {
            let _ = tx.send(Msg::Error(e));
            ctx.request_repaint();
            return;
        }
    };
    let _ = tx.send(Msg::Resolved(format!("{host} resolves to {ip}")));
    ctx.request_repaint();

    let mut seq = 0u32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(Msg::Finished("stopped".to_string()));
            ctx.request_repaint();
            return;
        }
        seq += 1;
        let started = Instant::now();
        let row = match ping_sized(ip, 64, timeout_ms, size) {
            Ok(reply) => PingRow {
                seq,
                from: reply.from.to_string(),
                size,
                ttl: Some(reply.ttl),
                rtt_ms: if reply.success() { Some(reply.rtt_ms) } else { None },
                status: reply.status_text().to_string(),
                ok: reply.success(),
            },
            Err(e) => PingRow {
                seq,
                from: "-".to_string(),
                size,
                ttl: None,
                rtt_ms: None,
                status: e,
                ok: false,
            },
        };
        let _ = tx.send(Msg::Row(row));
        ctx.request_repaint();

        if !continuous && seq >= count {
            break;
        }

        let wait = Duration::from_millis(interval_ms as u64).saturating_sub(started.elapsed());
        let deadline = Instant::now() + wait;
        loop {
            let now = Instant::now();
            if now >= deadline || cancel.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25).min(deadline - now));
        }
    }

    let _ = tx.send(Msg::Finished("completed".to_string()));
    ctx.request_repaint();
}
