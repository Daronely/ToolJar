//! Traceroute tool.
//!
//! Walks the path to a host by sending ICMP echo requests with an increasing
//! TTL. The Windows ICMP API is used, so no administrator rights are needed.
//! Reverse DNS lookups run on the worker thread, never on the UI thread.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

// ----------------------------------------------------------------------- data

#[derive(Clone)]
struct Hop {
    ttl: u8,
    addr: Option<Ipv4Addr>,
    name: Option<String>,
    rtts: [Option<u32>; 3],
    status: String,
    destination: bool,
}

impl Hop {
    fn average(&self) -> Option<f32> {
        let mut sum = 0.0f32;
        let mut count = 0.0f32;
        for value in self.rtts.iter().flatten() {
            sum += *value as f32;
            count += 1.0;
        }
        if count > 0.0 {
            Some(sum / count)
        } else {
            None
        }
    }
}

enum Msg {
    Resolved(String),
    Hop(Hop),
    Error(String),
    Finished(String),
}

#[cfg(not(windows))]
const PLATFORM_NOTE: &str =
    "On this platform ICMP is emulated with a TCP probe, so the trace cannot show intermediate hops.";

#[cfg(windows)]
const PLATFORM_NOTE: &str = "";

// ----------------------------------------------------------------------- tool

pub struct Traceroute {
    host: String,
    max_hops: u32,
    timeout_ms: u32,
    reverse_dns: bool,
    hops: Vec<Hop>,
    channel: Option<Channel<Msg>>,
    cancel: Arc<AtomicBool>,
    running: bool,
    target: String,
    note: String,
    error: Option<String>,
}

impl Default for Traceroute {
    fn default() -> Self {
        Self {
            host: String::new(),
            max_hops: 30,
            timeout_ms: 1000,
            reverse_dns: true,
            hops: Vec::new(),
            channel: None,
            cancel: Arc::new(AtomicBool::new(false)),
            running: false,
            target: String::new(),
            note: String::new(),
            error: None,
        }
    }
}

impl Traceroute {
    fn reset(&mut self) {
        self.hops.clear();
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

        let max_hops = self.max_hops.clamp(1, 64);
        let timeout_ms = self.timeout_ms;
        let reverse_dns = self.reverse_dns;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            run(host, tx, cancel, max_hops, timeout_ms, reverse_dns, ctx);
        });
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.note = "stopping...".to_string();
    }

    fn handle(&mut self, msg: Msg, toasts: &mut crate::tool::Toasts) {
        match msg {
            Msg::Resolved(text) => self.target = text,
            Msg::Hop(hop) => self.hops.push(hop),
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
                } else if ui::primary_button(ui, "Trace").clicked() || enter {
                    self.start(ctx.egui);
                }
                if ui::secondary_button(ui, "Clear").clicked() && !self.running {
                    self.reset();
                }
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Max hops").font(theme::font(11.0, "medium")).color(palette().muted));
                    ui.add(egui::DragValue::new(&mut self.max_hops).range(1..=64).speed(1.0));
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("Timeout").font(theme::font(11.0, "medium")).color(palette().muted));
                    ui.add(egui::DragValue::new(&mut self.timeout_ms).range(100..=10_000).speed(10.0).suffix(" ms"));
                });
            });

            ui.add_space(4.0);
            ui::switch_row(
                ui,
                "Reverse DNS",
                "Resolve the host name of every hop (runs on the worker thread)",
                &mut self.reverse_dns,
            );

            if !PLATFORM_NOTE.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(PLATFORM_NOTE).font(theme::font(12.0, "medium")).color(palette().warning));
            }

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
                    ui::badge(ui, "tracing", palette().accent);
                    ui.label(
                        RichText::new(format!("hop {} of {}", self.hops.len(), self.max_hops))
                            .font(theme::font(12.0, "medium"))
                            .color(palette().muted),
                    );
                } else if !self.note.is_empty() {
                    ui::badge(ui, &self.note, palette().muted);
                }
                if !self.target.is_empty() {
                    ui.label(RichText::new(&self.target).font(theme::mono(12.0)).color(palette().muted));
                }
            });
        });
    }

    fn hops_table(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card_flush(ui, |ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
                ui::card_title(ui, "Hops");
                ui.add_space(6.0);
                if self.hops.is_empty() {
                    ui::empty_state(ui, "route", "No hops yet", "Start a trace to see the route packets take.");
                    return;
                }
                let cols = [
                    Col { title: "HOP", weight: 0.6 },
                    Col { title: "HOST", weight: 2.4 },
                    Col { title: "RTT 1", weight: 1.0 },
                    Col { title: "RTT 2", weight: 1.0 },
                    Col { title: "RTT 3", weight: 1.0 },
                    Col { title: "AVG", weight: 1.0 },
                    Col { title: "STATUS", weight: 1.6 },
                ];
                table_header(ui, &cols);
                egui::ScrollArea::vertical()
                    .id_salt("traceroute_hops")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for hop in self.hops.iter() {
                            let host = match (&hop.name, hop.addr) {
                                (Some(name), Some(ip)) => format!("{name} ({ip})"),
                                (None, Some(ip)) => ip.to_string(),
                                _ => "*".to_string(),
                            };
                            let color = if hop.destination {
                                p.accent
                            } else if hop.addr.is_some() {
                                p.text
                            } else {
                                p.muted
                            };
                            let rtt_cell = |value: Option<u32>| {
                                Cell::new(
                                    value.map(|ms| format!("{ms} ms")).unwrap_or_else(|| "*".to_string()),
                                    if value.is_some() { p.text } else { p.faint },
                                )
                                .mono()
                            };
                            let cells = vec![
                                Cell::new(hop.ttl.to_string(), p.muted).mono(),
                                Cell::new(host, color),
                                rtt_cell(hop.rtts[0]),
                                rtt_cell(hop.rtts[1]),
                                rtt_cell(hop.rtts[2]),
                                Cell::new(
                                    hop.average().map(|ms| format!("{ms:.1} ms")).unwrap_or_else(|| "-".to_string()),
                                    p.text,
                                )
                                .mono(),
                                Cell::new(hop.status.clone(), if hop.destination { p.accent } else { p.muted }),
                            ];
                            let background = if hop.destination { Some(p.accent_softest()) } else { None };
                            table_row(ui, &cols, &cells, background);
                        }
                    });
            });
        });
    }
}

impl Tool for Traceroute {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("traceroute", "Traceroute", "Trace the route packets take to a host", "route", Tab::Network)
            .with_keywords(&["hops", "trace", "route", "tracert"])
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

        ui::scroll_area(ui, "traceroute_scroll", |ui| {
            self.controls(ui, ctx);
            ui.add_space(10.0);
            self.hops_table(ui);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(Traceroute::default()));
}

// --------------------------------------------------------------------- worker

fn run(
    host: String,
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
    max_hops: u32,
    timeout_ms: u32,
    reverse_dns: bool,
    ctx: egui::Context,
) {
    let target = match crate::icmp::resolve_v4(&host) {
        Ok(ip) => ip,
        Err(e) => {
            let _ = tx.send(Msg::Error(e));
            ctx.request_repaint();
            return;
        }
    };
    let _ = tx.send(Msg::Resolved(format!("{host} resolves to {target}")));
    ctx.request_repaint();

    for ttl in 1..=max_hops as u8 {
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(Msg::Finished("stopped".to_string()));
            ctx.request_repaint();
            return;
        }

        let mut hop = Hop {
            ttl,
            addr: None,
            name: None,
            rtts: [None; 3],
            status: String::new(),
            destination: false,
        };
        let mut reached = false;

        for index in 0..3 {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            match crate::icmp::ping(target, ttl, timeout_ms) {
                Ok(reply) => {
                    if reply.status == 0 {
                        hop.addr = Some(reply.from);
                        hop.rtts[index] = Some(reply.rtt_ms);
                        reached = true;
                    } else if reply.status == 11013 || reply.status == 11048 {
                        if hop.addr.is_none() {
                            hop.addr = Some(reply.from);
                        }
                        hop.rtts[index] = Some(reply.rtt_ms);
                    } else if hop.status.is_empty() {
                        hop.status = reply.status_text().to_string();
                    }
                }
                Err(_) => {
                    if hop.status.is_empty() {
                        hop.status = "Request timed out".to_string();
                    }
                }
            }
        }

        hop.destination = reached && hop.addr == Some(target);
        if hop.destination {
            hop.status = "Destination reached".to_string();
        } else if hop.addr.is_some() {
            hop.status = "TTL expired in transit".to_string();
        } else if hop.status.is_empty() {
            hop.status = "No reply".to_string();
        }

        if reverse_dns {
            if let Some(ip) = hop.addr {
                hop.name = ptr_lookup(ip);
            }
        }

        let done = hop.destination;
        let _ = tx.send(Msg::Hop(hop));
        ctx.request_repaint();
        if done {
            break;
        }
    }

    let _ = tx.send(Msg::Finished("completed".to_string()));
    ctx.request_repaint();
}

// ------------------------------------------------------------- reverse lookup

fn ptr_lookup(ip: Ipv4Addr) -> Option<String> {
    let server = system_resolver()?;
    let qname = reverse_name(ip);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let id = (nanos & 0xFFFF) as u16;
    let packet = build_ptr_query(id, &qname)?;
    let response = exchange(server, &packet, Duration::from_millis(900))?;
    parse_ptr_answer(&response)
}

fn system_resolver() -> Option<IpAddr> {
    for server in crate::dns::current_servers() {
        if let Ok(ip) = server.parse::<IpAddr>() {
            return Some(ip);
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") {
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix("nameserver") {
                    if let Ok(ip) = rest.trim().parse::<IpAddr>() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

fn reverse_name(ip: Ipv4Addr) -> String {
    let octets = ip.octets();
    format!("{}.{}.{}.{}.in-addr.arpa", octets[3], octets[2], octets[1], octets[0])
}

fn build_ptr_query(id: u16, qname: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&id.to_be_bytes());
    buf.extend_from_slice(&0x0100u16.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    for label in qname.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        buf.push(label.len() as u8);
        buf.extend_from_slice(label.as_bytes());
    }
    buf.push(0);
    buf.extend_from_slice(&12u16.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    Some(buf)
}

fn exchange(server: IpAddr, packet: &[u8], timeout: Duration) -> Option<Vec<u8>> {
    let bind = if server.is_ipv4() {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 0)
    };
    let socket = UdpSocket::bind(bind).ok()?;
    socket.set_read_timeout(Some(timeout)).ok();
    socket.set_write_timeout(Some(timeout)).ok();
    let target = SocketAddr::new(server, 53);
    socket.send_to(packet, target).ok()?;
    let mut buf = [0u8; 2048];
    let (len, _) = socket.recv_from(&mut buf).ok()?;
    Some(buf[..len].to_vec())
}

fn parse_ptr_answer(buf: &[u8]) -> Option<String> {
    if buf.len() < 12 {
        return None;
    }
    let qd = u16::from_be_bytes([buf[4], buf[5]]) as usize;
    let an = u16::from_be_bytes([buf[6], buf[7]]) as usize;
    let mut pos = 12;
    for _ in 0..qd {
        let (_, next) = read_name(buf, pos)?;
        pos = next + 4;
        if pos > buf.len() {
            return None;
        }
    }
    for _ in 0..an {
        let (_, after_name) = read_name(buf, pos)?;
        if after_name + 10 > buf.len() {
            return None;
        }
        let rtype = u16::from_be_bytes([buf[after_name], buf[after_name + 1]]);
        let rdlen = u16::from_be_bytes([buf[after_name + 8], buf[after_name + 9]]) as usize;
        let rdata = after_name + 10;
        if rdata + rdlen > buf.len() {
            return None;
        }
        if rtype == 12 {
            let (name, _) = read_name(buf, rdata)?;
            if !name.is_empty() {
                return Some(name);
            }
        }
        pos = rdata + rdlen;
    }
    None
}

fn read_name(buf: &[u8], start: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut pos = start;
    let mut next = start;
    let mut jumped = false;
    let mut hops = 0;
    loop {
        if pos >= buf.len() {
            return None;
        }
        let len = buf[pos];
        if len & 0xC0 == 0xC0 {
            if pos + 1 >= buf.len() {
                return None;
            }
            let offset = (((len & 0x3F) as usize) << 8) | buf[pos + 1] as usize;
            if !jumped {
                next = pos + 2;
                jumped = true;
            }
            pos = offset;
            hops += 1;
            if hops > 32 || offset >= buf.len() {
                return None;
            }
            continue;
        }
        if len == 0 {
            if !jumped {
                next = pos + 1;
            }
            break;
        }
        let label_len = len as usize;
        if pos + 1 + label_len > buf.len() {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(&buf[pos + 1..pos + 1 + label_len]));
        pos += 1 + label_len;
    }
    Some((name, next))
}
