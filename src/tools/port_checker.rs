//! Port Checker tool.
//!
//! Opens TCP connections to a list of ports in parallel on background threads
//! and reports open, closed or filtered together with the handshake latency.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, Key, Pos2, RichText, Sense, Stroke, TextEdit, Ui, Vec2};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Channel, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const COMMON_PORTS: &str = "21, 22, 25, 53, 80, 110, 143, 443, 3306, 3389, 8080";
const MAX_PORTS: usize = 4096;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PortState {
    Open,
    Closed,
    Filtered,
}

impl PortState {
    fn label(self) -> &'static str {
        match self {
            PortState::Open => "open",
            PortState::Closed => "closed",
            PortState::Filtered => "filtered",
        }
    }

    fn color(self) -> Color32 {
        let p = palette();
        match self {
            PortState::Open => p.success,
            PortState::Closed => p.muted,
            PortState::Filtered => p.warning,
        }
    }
}

#[derive(Clone)]
struct PortResult {
    port: u16,
    state: PortState,
    ms: Option<f32>,
}

enum Msg {
    Row(PortResult),
    Error(String),
    Finished(String),
}

fn service_name(port: u16) -> &'static str {
    match port {
        21 => "FTP",
        22 => "SSH",
        23 => "Telnet",
        25 => "SMTP",
        53 => "DNS",
        80 => "HTTP",
        110 => "POP3",
        111 => "RPC",
        135 => "MSRPC",
        139 => "NetBIOS",
        143 => "IMAP",
        443 => "HTTPS",
        445 => "SMB",
        465 => "SMTPS",
        587 => "Submission",
        993 => "IMAPS",
        995 => "POP3S",
        1433 => "MSSQL",
        1521 => "Oracle",
        3306 => "MySQL",
        3389 => "RDP",
        5432 => "PostgreSQL",
        5900 => "VNC",
        6379 => "Redis",
        8080 => "HTTP alternate",
        8443 => "HTTPS alternate",
        27017 => "MongoDB",
        _ => "",
    }
}

// ----------------------------------------------------------------------- tool

pub struct PortChecker {
    host: String,
    ports_text: String,
    timeout_ms: u32,
    range_enabled: bool,
    range_start: u32,
    range_end: u32,
    rows: Vec<PortResult>,
    total: usize,
    channel: Option<Channel<Msg>>,
    cancel: Arc<AtomicBool>,
    running: bool,
    note: String,
    error: Option<String>,
    target: String,
}

impl Default for PortChecker {
    fn default() -> Self {
        Self {
            host: String::new(),
            ports_text: COMMON_PORTS.to_string(),
            timeout_ms: 800,
            range_enabled: false,
            range_start: 1,
            range_end: 1024,
            rows: Vec::new(),
            total: 0,
            channel: None,
            cancel: Arc::new(AtomicBool::new(false)),
            running: false,
            note: String::new(),
            error: None,
            target: String::new(),
        }
    }
}

impl PortChecker {
    fn collect_ports(&self) -> Result<Vec<u16>, String> {
        let mut ports: Vec<u16> = Vec::new();
        for part in self.ports_text.split([',', ' ', ';', '\n', '\t']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((from, to)) = part.split_once('-') {
                let from: u16 = from
                    .trim()
                    .parse()
                    .map_err(|_| format!("{part} is not a valid port range"))?;
                let to: u16 = to
                    .trim()
                    .parse()
                    .map_err(|_| format!("{part} is not a valid port range"))?;
                if from > to {
                    return Err(format!("{part} starts after it ends"));
                }
                for port in from..=to {
                    if !ports.contains(&port) {
                        ports.push(port);
                    }
                    if ports.len() > MAX_PORTS {
                        return Err(format!("the scan is limited to {MAX_PORTS} ports"));
                    }
                }
            } else {
                let port: u16 = part
                    .parse()
                    .map_err(|_| format!("{part} is not a valid port number"))?;
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
        }

        if self.range_enabled {
            let from = self.range_start.min(65_535);
            let to = self.range_end.min(65_535);
            if from > to {
                return Err("The range starts after it ends.".to_string());
            }
            for port in from..=to {
                let port = port as u16;
                if !ports.contains(&port) {
                    ports.push(port);
                }
                if ports.len() > MAX_PORTS {
                    return Err(format!("the scan is limited to {MAX_PORTS} ports"));
                }
            }
        }

        if ports.is_empty() {
            return Err("Enter at least one port.".to_string());
        }
        ports.sort_unstable();
        Ok(ports)
    }

    fn start(&mut self, ctx: &egui::Context) {
        let host = self.host.trim().to_string();
        if host.is_empty() {
            self.error = Some("Enter a host name or an IP address first.".to_string());
            return;
        }
        let ports = match self.collect_ports() {
            Ok(ports) => ports,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };

        self.error = None;
        self.note.clear();
        self.target.clear();
        self.rows.clear();
        self.total = ports.len();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let (tx, channel) = Channel::new();
        self.channel = Some(channel);
        self.running = true;

        let timeout = Duration::from_millis(self.timeout_ms.max(50) as u64);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            run(host, ports, timeout, tx, cancel, ctx);
        });
    }

    fn stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.note = "stopping...".to_string();
    }

    fn handle(&mut self, msg: Msg, toasts: &mut crate::tool::Toasts) {
        match msg {
            Msg::Row(row) => {
                self.rows.push(row);
                self.rows.sort_unstable_by_key(|r| r.port);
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

    fn controls(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        ui::card(ui, |ui| {
            ui::card_title(ui, "Target");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 190.0).max(140.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.host)
                        .hint_text("host name or IP address")
                        .desired_width(width),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if self.running {
                    if ui::danger_button(ui, "Stop").clicked() {
                        self.stop();
                    }
                } else if ui::primary_button(ui, "Scan").clicked() || enter {
                    self.start(ctx.egui);
                }
                if ui::secondary_button(ui, "Clear").clicked() && !self.running {
                    self.rows.clear();
                    self.total = 0;
                    self.error = None;
                    self.note.clear();
                }
            });

            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Ports").font(theme::font(11.0, "medium")).color(palette().muted));
                ui.add(
                    TextEdit::singleline(&mut self.ports_text)
                        .hint_text("comma separated, ranges allowed, for example 80, 443, 8000-8010")
                        .desired_width(ui.available_width()),
                );
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui::secondary_button(ui, "Common ports").clicked() && !self.running {
                    self.ports_text = COMMON_PORTS.to_string();
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new("Timeout").font(theme::font(11.0, "medium")).color(palette().muted));
                    ui.add(egui::DragValue::new(&mut self.timeout_ms).range(50..=10_000).speed(50.0).suffix(" ms"));
                });
            });

            ui.add_space(4.0);
            ui::switch_row(ui, "Scan a range", "Add every port of the range to the list", &mut self.range_enabled);
            if self.range_enabled {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("From").font(theme::font(11.0, "medium")).color(palette().muted));
                    ui.add(egui::DragValue::new(&mut self.range_start).range(1..=65_535).speed(1.0));
                    ui.label(RichText::new("to").font(theme::font(11.0, "medium")).color(palette().muted));
                    ui.add(egui::DragValue::new(&mut self.range_end).range(1..=65_535).speed(1.0));
                });
            }

            if let Some(error) = self.error.clone() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    crate::icons::show(ui, "alert-circle", 15.0, palette().danger);
                    ui.label(RichText::new(error).color(palette().danger));
                });
            }

            if self.total > 0 {
                ui.add_space(8.0);
                let fraction = self.rows.len() as f32 / self.total as f32;
                ui::progress_bar(ui, fraction, palette().accent);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if self.running {
                        ui::badge(ui, "scanning", palette().accent);
                    } else if !self.note.is_empty() {
                        ui::badge(ui, &self.note, palette().muted);
                    }
                    ui.label(
                        RichText::new(format!("{} of {} ports checked", self.rows.len(), self.total))
                            .font(theme::font(12.0, "medium"))
                            .color(palette().muted),
                    );
                    if !self.target.is_empty() {
                        ui.label(RichText::new(&self.target).font(theme::mono(12.0)).color(palette().muted));
                    }
                });
            }
        });
    }

    fn results(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card_flush(ui, |ui| {
            egui::Frame::none().inner_margin(egui::Margin::same(12.0)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::card_title(ui, "Results");
                    ui.add_space(6.0);
                    let open = self.rows.iter().filter(|r| r.state == PortState::Open).count();
                    let closed = self.rows.iter().filter(|r| r.state == PortState::Closed).count();
                    let filtered = self.rows.iter().filter(|r| r.state == PortState::Filtered).count();
                    if !self.rows.is_empty() {
                        ui::badge(ui, &format!("{open} open"), p.success);
                        ui::badge(ui, &format!("{closed} closed"), p.muted);
                        ui::badge(ui, &format!("{filtered} filtered"), p.warning);
                    }
                });
                ui.add_space(6.0);

                if self.rows.is_empty() {
                    ui::empty_state(
                        ui,
                        "door-open",
                        "No ports checked yet",
                        "Enter a host and a list of ports, then start the scan.",
                    );
                    return;
                }

                let cols = [
                    Col { title: "PORT", weight: 0.9 },
                    Col { title: "SERVICE", weight: 1.8 },
                    Col { title: "STATE", weight: 1.0 },
                    Col { title: "HANDSHAKE", weight: 1.3 },
                ];
                table_header(ui, &cols);
                egui::ScrollArea::vertical()
                    .id_salt("port_checker_rows")
                    .max_height(320.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for row in self.rows.iter() {
                            let cells = vec![
                                Cell::new(row.port.to_string(), p.text).mono(),
                                Cell::new(service_name(row.port), p.muted),
                                Cell::new(row.state.label(), row.state.color()),
                                Cell::new(
                                    row.ms.map(|ms| format!("{ms:.1} ms")).unwrap_or_else(|| "-".to_string()),
                                    p.text,
                                )
                                .mono(),
                            ];
                            let background = if row.state == PortState::Open { Some(p.success_soft()) } else { None };
                            table_row(ui, &cols, &cells, background);
                        }
                    });
            });
        });
    }
}

impl Tool for PortChecker {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("port-checker", "Port Checker", "Test whether TCP ports are reachable", "door-open", Tab::Network)
            .with_keywords(&["port", "scan", "tcp", "open ports"])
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

        ui::scroll_area(ui, "port_checker_scroll", |ui| {
            self.controls(ui, ctx);
            ui.add_space(10.0);
            self.results(ui);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(PortChecker::default()));
}

// --------------------------------------------------------------------- worker

fn probe(ip: IpAddr, port: u16, timeout: Duration) -> (PortState, Option<f32>) {
    let addr = SocketAddr::new(ip, port);
    let started = Instant::now();
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(stream) => {
            drop(stream);
            (PortState::Open, Some(started.elapsed().as_secs_f32() * 1000.0))
        }
        Err(e) => match e.kind() {
            ErrorKind::TimedOut => (PortState::Filtered, None),
            ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => {
                (PortState::Closed, None)
            }
            _ => (PortState::Filtered, None),
        },
    }
}

fn run(
    host: String,
    ports: Vec<u16>,
    timeout: Duration,
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    let addrs = match crate::net::resolve(&host) {
        Ok(addrs) => addrs,
        Err(e) => {
            let _ = tx.send(Msg::Error(e));
            ctx.request_repaint();
            return;
        }
    };
    let Some(target) = addrs.first().copied() else {
        let _ = tx.send(Msg::Error(format!("{host} did not resolve to any address")));
        ctx.request_repaint();
        return;
    };

    let queue = Arc::new(Mutex::new(VecDeque::from(ports)));
    let workers = 32.min(queue.lock().map(|q| q.len()).unwrap_or(1)).max(1);

    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let queue = queue.clone();
        let tx = tx.clone();
        let cancel = cancel.clone();
        let ctx = ctx.clone();
        handles.push(std::thread::spawn(move || loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let next = queue.lock().ok().and_then(|mut q| q.pop_front());
            let Some(port) = next else { break };
            let (state, ms) = probe(target, port, timeout);
            if tx.send(Msg::Row(PortResult { port, state, ms })).is_err() {
                break;
            }
            ctx.request_repaint();
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }

    let stopped = cancel.load(Ordering::Relaxed);
    let _ = tx.send(Msg::Finished(if stopped { "stopped" } else { "completed" }.to_string()));
    let _ = ctx.request_repaint();
}
