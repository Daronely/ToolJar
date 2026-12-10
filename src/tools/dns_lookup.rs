//! DNS Lookup tool.
//!
//! A small DNS client built on `std::net::UdpSocket`. It builds the query
//! packet itself, parses answers with full name compression support and can
//! talk to any resolver the user picks.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Key, RichText, TextEdit, Ui};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

// ---------------------------------------------------------------- record types

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RType {
    A,
    Aaaa,
    Cname,
    Mx,
    Txt,
    Ns,
    Soa,
    Ptr,
    Caa,
}

impl RType {
    const ALL: [RType; 9] = [
        RType::A,
        RType::Aaaa,
        RType::Cname,
        RType::Mx,
        RType::Txt,
        RType::Ns,
        RType::Soa,
        RType::Ptr,
        RType::Caa,
    ];

    fn code(self) -> u16 {
        match self {
            RType::A => 1,
            RType::Ns => 2,
            RType::Cname => 5,
            RType::Soa => 6,
            RType::Ptr => 12,
            RType::Mx => 15,
            RType::Txt => 16,
            RType::Aaaa => 28,
            RType::Caa => 257,
        }
    }

    fn name(self) -> &'static str {
        match self {
            RType::A => "A",
            RType::Aaaa => "AAAA",
            RType::Cname => "CNAME",
            RType::Mx => "MX",
            RType::Txt => "TXT",
            RType::Ns => "NS",
            RType::Soa => "SOA",
            RType::Ptr => "PTR",
            RType::Caa => "CAA",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            RType::A => "IPv4 address",
            RType::Aaaa => "IPv6 address",
            RType::Cname => "Alias",
            RType::Mx => "Mail exchanger",
            RType::Txt => "Text record",
            RType::Ns => "Name server",
            RType::Soa => "Start of authority",
            RType::Ptr => "Reverse lookup",
            RType::Caa => "Certificate authority",
        }
    }
}

/// Resolver choices. The first entry uses the system configuration, the last
/// one is the custom server field.
const RESOLVERS: [(&str, &str); 7] = [
    ("System default", ""),
    ("Cloudflare", "1.1.1.1"),
    ("Google", "8.8.8.8"),
    ("Quad9", "9.9.9.9"),
    ("Shecan", "178.22.122.100"),
    ("OpenDNS", "208.67.222.222"),
    ("Custom server", ""),
];

const CUSTOM_INDEX: usize = RESOLVERS.len() - 1;

// ----------------------------------------------------------------------- data

#[derive(Clone)]
struct Record {
    name: String,
    ttl: u32,
    value: String,
}

#[derive(Clone)]
struct TypeResult {
    rtype: RType,
    server: String,
    elapsed_ms: f32,
    records: Vec<Record>,
    error: Option<String>,
}

struct Parsed {
    rcode: u16,
    truncated: bool,
    answers: Vec<Record>,
}

// ----------------------------------------------------------------------- tool

pub struct DnsLookup {
    domain: String,
    types: [bool; 9],
    resolver: usize,
    custom_server: String,
    timeout_ms: u32,
    job: Job<Vec<TypeResult>>,
    cancel: Arc<AtomicBool>,
    results: Vec<TypeResult>,
    error: Option<String>,
    summary: String,
}

impl Default for DnsLookup {
    fn default() -> Self {
        let mut types = [false; 9];
        types[0] = true;
        types[1] = true;
        Self {
            domain: String::new(),
            types,
            resolver: 0,
            custom_server: String::new(),
            timeout_ms: 2000,
            job: Job::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            results: Vec::new(),
            error: None,
            summary: String::new(),
        }
    }
}

impl DnsLookup {
    fn selected_types(&self) -> Vec<RType> {
        RType::ALL
            .iter()
            .enumerate()
            .filter(|(index, _)| self.types[*index])
            .map(|(_, rtype)| *rtype)
            .collect()
    }

    fn servers(&self) -> Result<Vec<IpAddr>, String> {
        if self.resolver == CUSTOM_INDEX {
            let text = self.custom_server.trim();
            if text.is_empty() {
                return Err("Enter the address of the custom DNS server.".to_string());
            }
            let ip: IpAddr = text
                .parse()
                .map_err(|_| format!("{text} is not a valid IP address"))?;
            return Ok(vec![ip]);
        }
        let configured = RESOLVERS[self.resolver].1;
        if !configured.is_empty() {
            let ip: IpAddr = configured
                .parse()
                .map_err(|_| format!("{configured} is not a valid IP address"))?;
            return Ok(vec![ip]);
        }
        let servers = system_servers();
        if servers.is_empty() {
            return Err("No system DNS server was found. Pick a custom resolver instead.".to_string());
        }
        Ok(servers)
    }

    fn start(&mut self, ctx: &egui::Context, preset: bool) {
        let domain = self.domain.trim().to_string();
        if domain.is_empty() {
            self.error = Some("Enter a domain name or an IP address first.".to_string());
            return;
        }
        if preset {
            self.types = [false; 9];
            for index in [0usize, 1, 2, 3, 4, 5] {
                self.types[index] = true;
            }
        }
        let types = self.selected_types();
        if types.is_empty() {
            self.error = Some("Select at least one record type.".to_string());
            return;
        }
        let servers = match self.servers() {
            Ok(servers) => servers,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };

        self.error = None;
        self.results.clear();
        self.summary.clear();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let timeout = Duration::from_millis(self.timeout_ms.max(200) as u64);
        self.job = Job::spawn(ctx, move || run(domain, types, servers, timeout, cancel));
    }

    fn controls(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let running = self.job.is_running();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Query");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 230.0).max(140.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.domain)
                        .hint_text("domain name, for example example.com")
                        .desired_width(width),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if running {
                    if ui::danger_button(ui, "Stop").clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                        self.job.cancel();
                    }
                } else if ui::primary_button(ui, "Look up").clicked() || enter {
                    self.start(ctx.egui, false);
                }
            });

            ui.add_space(8.0);
            ui::section_label(ui, "Record types");
            ui.horizontal_wrapped(|ui| {
                for (index, rtype) in RType::ALL.iter().enumerate() {
                    ui.checkbox(&mut self.types[index], rtype.name()).on_hover_text(rtype.hint());
                    ui.add_space(6.0);
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui::secondary_button(ui, "Common record types").clicked() && !running {
                    self.start(ctx.egui, true);
                }
                if ui::secondary_button(ui, "Select all").clicked() {
                    self.types = [true; 9];
                }
                if ui::secondary_button(ui, "Clear selection").clicked() {
                    self.types = [false; 9];
                }
            });

            ui.add_space(8.0);
            ui::section_label(ui, "Resolver");
            ui.horizontal_wrapped(|ui| {
                let selected = RESOLVERS[self.resolver].0;
                egui::ComboBox::from_label("")
                    .selected_text(selected)
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for (index, (label, _)) in RESOLVERS.iter().enumerate() {
                            ui.selectable_value(&mut self.resolver, index, *label);
                        }
                    });
                if self.resolver == CUSTOM_INDEX {
                    ui.add(
                        TextEdit::singleline(&mut self.custom_server)
                            .hint_text("server address, for example 1.1.1.1")
                            .desired_width(200.0),
                    );
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new("Timeout").font(theme::font(11.0, "medium")).color(palette().muted));
                    ui.add(egui::DragValue::new(&mut self.timeout_ms).range(200..=10_000).speed(50.0).suffix(" ms"));
                });
            });

            if let Some(error) = self.error.clone() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    crate::icons::show(ui, "alert-circle", 15.0, palette().danger);
                    ui.label(RichText::new(error).color(palette().danger));
                });
            }

            if !self.summary.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&self.summary).font(theme::font(12.0, "medium")).color(palette().muted));
            }
        });
    }

    fn results_view(&mut self, ui: &mut Ui) {
        let p = palette();
        if self.results.is_empty() {
            ui::card(ui, |ui| {
                ui::empty_state(
                    ui,
                    "search-code",
                    "No records yet",
                    "Enter a domain, pick the record types and run a lookup.",
                );
            });
            return;
        }

        for result in self.results.iter() {
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::badge(ui, result.rtype.name(), p.accent);
                    ui.label(
                        RichText::new(result.rtype.hint())
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{} via {} in {:.1} ms", result.records.len(), result.server, result.elapsed_ms))
                                .font(theme::font(11.0, "medium"))
                                .color(p.faint),
                        );
                    });
                });
                ui.add_space(6.0);

                if let Some(error) = &result.error {
                    ui.horizontal(|ui| {
                        crate::icons::show(ui, "alert-triangle", 15.0, p.danger);
                        ui.label(RichText::new(error).color(p.danger));
                    });
                    return;
                }

                if result.records.is_empty() {
                    ui.label(
                        RichText::new("The server answered but returned no records of this type.")
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                    return;
                }

                for record in result.records.iter() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&record.name).font(theme::mono(12.0)).color(p.muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui::copy_button(ui, &record.value);
                            ui.label(
                                RichText::new(format!("TTL {}", format_ttl(record.ttl)))
                                    .font(theme::font(11.0, "medium"))
                                    .color(p.faint),
                            );
                        });
                    });
                    ui.label(RichText::new(&record.value).font(theme::mono(12.0)).color(p.text));
                    ui::soft_separator(ui);
                }
            });
            ui.add_space(8.0);
        }
    }
}

impl Tool for DnsLookup {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("dns-lookup", "DNS Lookup", "Query DNS records from any resolver", "search-code", Tab::Network)
            .with_keywords(&["a record", "mx", "txt", "ns", "nameserver", "resolve"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if let Some(results) = self.job.poll() {
            let failed = results.iter().filter(|r| r.error.is_some()).count();
            let total: usize = results.iter().map(|r| r.records.len()).sum();
            let servers: Vec<String> = results.iter().map(|r| r.server.clone()).collect();
            let mut unique: Vec<String> = Vec::new();
            for server in servers {
                if !unique.contains(&server) {
                    unique.push(server);
                }
            }
            self.summary = format!(
                "{total} record(s) from {} in {} query(s)",
                unique.join(", "),
                results.len()
            );
            self.results = results;
            if failed > 0 {
                ctx.toasts.warning(format!("{failed} record type(s) could not be resolved"));
            } else {
                ctx.toasts.success("DNS lookup finished");
            }
        }

        ui::scroll_area(ui, "dns_lookup_scroll", |ui| {
            self.controls(ui, ctx);
            ui.add_space(10.0);
            self.results_view(ui);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(DnsLookup::default()));
}

// ------------------------------------------------------------------- helpers

fn format_ttl(ttl: u32) -> String {
    if ttl >= 86_400 {
        format!("{}d", ttl / 86_400)
    } else if ttl >= 3_600 {
        format!("{}h", ttl / 3_600)
    } else if ttl >= 60 {
        format!("{}m", ttl / 60)
    } else {
        format!("{ttl}s")
    }
}

fn system_servers() -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for server in crate::dns::current_servers() {
        if let Ok(ip) = server.parse::<IpAddr>() {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
    }
    #[cfg(not(windows))]
    {
        if out.is_empty() {
            if let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") {
                for line in text.lines() {
                    if let Some(rest) = line.trim().strip_prefix("nameserver") {
                        if let Ok(ip) = rest.trim().parse::<IpAddr>() {
                            if !out.contains(&ip) {
                                out.push(ip);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn reverse_name(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(v6) => {
            let mut out = String::new();
            for byte in v6.octets().iter().rev() {
                out.push_str(&format!("{:x}.{:x}.", byte & 0x0F, byte >> 4));
            }
            out.push_str("ip6.arpa");
            out
        }
    }
}

fn query_name(domain: &str, rtype: RType) -> Result<String, String> {
    if rtype == RType::Ptr {
        if let Ok(ip) = domain.parse::<IpAddr>() {
            return Ok(reverse_name(ip));
        }
        let lower = domain.to_lowercase();
        if lower.ends_with(".in-addr.arpa") || lower.ends_with(".ip6.arpa") {
            return Ok(domain.to_string());
        }
        return Err("A PTR lookup needs an IP address or a .in-addr.arpa name.".to_string());
    }
    if domain.parse::<IpAddr>().is_ok() {
        return Err("Enter a domain name for this record type.".to_string());
    }
    Ok(domain.to_string())
}

fn type_name(code: u16) -> String {
    for rtype in RType::ALL {
        if rtype.code() == code {
            return rtype.name().to_string();
        }
    }
    format!("TYPE{code}")
}

fn rcode_text(code: u16) -> &'static str {
    match code {
        0 => "no error",
        1 => "format error",
        2 => "server failure",
        3 => "NXDOMAIN, the name does not exist",
        4 => "not implemented",
        5 => "the query was refused",
        _ => "unknown response code",
    }
}

// ---------------------------------------------------------------- dns client

fn run(
    domain: String,
    types: Vec<RType>,
    servers: Vec<IpAddr>,
    timeout: Duration,
    cancel: Arc<AtomicBool>,
) -> Vec<TypeResult> {
    let mut out = Vec::new();
    for rtype in types {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let started = Instant::now();
        let qname = match query_name(&domain, rtype) {
            Ok(name) => name,
            Err(e) => {
                out.push(TypeResult {
                    rtype,
                    server: "-".to_string(),
                    elapsed_ms: 0.0,
                    records: Vec::new(),
                    error: Some(e),
                });
                continue;
            }
        };

        let mut last_error = "no resolver was tried".to_string();
        let mut answered = false;
        for server in &servers {
            match query(*server, &qname, rtype.code(), timeout) {
                Ok(records) => {
                    out.push(TypeResult {
                        rtype,
                        server: server.to_string(),
                        elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                        records,
                        error: None,
                    });
                    answered = true;
                    break;
                }
                Err(e) => last_error = e,
            }
        }
        if !answered {
            out.push(TypeResult {
                rtype,
                server: servers
                    .first()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "-".to_string()),
                elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
                records: Vec::new(),
                error: Some(last_error),
            });
        }
    }
    out
}

fn query(server: IpAddr, qname: &str, qtype: u16, timeout: Duration) -> Result<Vec<Record>, String> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let id = (nanos & 0xFFFF) as u16;
    let packet = build_query(id, qname, qtype)?;
    let response = exchange_udp(server, &packet, timeout)?;
    let mut parsed = parse_response(&response)?;
    if parsed.truncated {
        let tcp = exchange_tcp(server, &packet, timeout)?;
        parsed = parse_response(&tcp)?;
    }
    if parsed.rcode != 0 {
        return Err(format!("{} answered with {}", server, rcode_text(parsed.rcode)));
    }
    Ok(parsed.answers)
}

fn encode_name(name: &str) -> Result<Vec<u8>, String> {
    let trimmed = name.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        return Err("the domain name is empty".to_string());
    }
    let mut out = Vec::with_capacity(trimmed.len() + 2);
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("{name} contains an invalid label"));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Ok(out)
}

fn build_query(id: u16, qname: &str, qtype: u16) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&id.to_be_bytes());
    buf.extend_from_slice(&0x0100u16.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    buf.extend_from_slice(&encode_name(qname)?);
    buf.extend_from_slice(&qtype.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    Ok(buf)
}

fn exchange_udp(server: IpAddr, packet: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
    let bind = if server.is_ipv4() {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    };
    let socket = UdpSocket::bind(bind).map_err(|e| format!("cannot open a UDP socket: {e}"))?;
    socket.set_read_timeout(Some(timeout)).ok();
    socket.set_write_timeout(Some(timeout)).ok();
    let target = SocketAddr::new(server, 53);

    let mut last = String::new();
    for _ in 0..2 {
        socket
            .send_to(packet, target)
            .map_err(|e| format!("cannot send the query to {server}: {e}"))?;
        let mut buf = [0u8; 4096];
        match socket.recv_from(&mut buf) {
            Ok((len, _)) => return Ok(buf[..len].to_vec()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!(
        "{server} did not answer within {} ms ({last})",
        timeout.as_millis()
    ))
}

fn exchange_tcp(server: IpAddr, packet: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
    let mut stream = TcpStream::connect_timeout(&SocketAddr::new(server, 53), timeout)
        .map_err(|e| format!("cannot connect to {server}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();

    let mut framed = Vec::with_capacity(packet.len() + 2);
    framed.extend_from_slice(&(packet.len() as u16).to_be_bytes());
    framed.extend_from_slice(packet);
    stream
        .write_all(&framed)
        .map_err(|e| format!("cannot send the query to {server}: {e}"))?;

    let mut len_buf = [0u8; 2];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("{server} closed the connection: {e}"))?;
    let len = u16::from_be_bytes(len_buf) as usize;
    let mut body = vec![0u8; len];
    stream
        .read_exact(&mut body)
        .map_err(|e| format!("{server} sent a truncated response: {e}"))?;
    Ok(body)
}

fn parse_response(buf: &[u8]) -> Result<Parsed, String> {
    if buf.len() < 12 {
        return Err("the response is too short to be a DNS packet".to_string());
    }
    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    let rcode = flags & 0x000F;
    let truncated = flags & 0x0200 != 0;
    let qd = u16::from_be_bytes([buf[4], buf[5]]) as usize;
    let an = u16::from_be_bytes([buf[6], buf[7]]) as usize;

    let mut pos = 12;
    for _ in 0..qd {
        let (_, next) = read_name(buf, pos).ok_or_else(|| "the question section is malformed".to_string())?;
        pos = next + 4;
        if pos > buf.len() {
            return Err("the question section is truncated".to_string());
        }
    }

    let mut answers = Vec::new();
    for _ in 0..an {
        let Some((record, next)) = read_record(buf, pos) else { break };
        answers.push(record);
        pos = next;
    }

    Ok(Parsed { rcode, truncated, answers })
}

fn read_record(buf: &[u8], pos: usize) -> Option<(Record, usize)> {
    let (name, after_name) = read_name(buf, pos)?;
    if after_name + 10 > buf.len() {
        return None;
    }
    let rtype = u16::from_be_bytes([buf[after_name], buf[after_name + 1]]);
    let ttl = u32::from_be_bytes([
        buf[after_name + 4],
        buf[after_name + 5],
        buf[after_name + 6],
        buf[after_name + 7],
    ]);
    let rdlen = u16::from_be_bytes([buf[after_name + 8], buf[after_name + 9]]) as usize;
    let rdata = after_name + 10;
    if rdata + rdlen > buf.len() {
        return None;
    }
    let value = parse_rdata(buf, rtype, rdata, rdlen);
    Some((Record { name, ttl, value }, rdata + rdlen))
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

fn parse_rdata(buf: &[u8], rtype: u16, offset: usize, rdlen: usize) -> String {
    let end = (offset + rdlen).min(buf.len());
    if offset > buf.len() {
        return "invalid record".to_string();
    }
    match rtype {
        1 => {
            if rdlen == 4 && end <= buf.len() {
                Ipv4Addr::from([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]]).to_string()
            } else {
                format!("invalid A record ({rdlen} bytes)")
            }
        }
        28 => {
            if rdlen == 16 && end <= buf.len() {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&buf[offset..offset + 16]);
                Ipv6Addr::from(octets).to_string()
            } else {
                format!("invalid AAAA record ({rdlen} bytes)")
            }
        }
        2 | 5 | 12 => read_name(buf, offset)
            .map(|(name, _)| name)
            .unwrap_or_else(|| "invalid name".to_string()),
        15 => {
            if rdlen < 3 {
                return "invalid MX record".to_string();
            }
            let preference = u16::from_be_bytes([buf[offset], buf[offset + 1]]);
            let name = read_name(buf, offset + 2)
                .map(|(name, _)| name)
                .unwrap_or_else(|| "invalid name".to_string());
            format!("{preference} {name}")
        }
        16 => {
            let mut parts: Vec<String> = Vec::new();
            let mut pos = offset;
            while pos < end {
                let len = buf[pos] as usize;
                if pos + 1 + len > end {
                    break;
                }
                parts.push(format!("\"{}\"", String::from_utf8_lossy(&buf[pos + 1..pos + 1 + len])));
                pos += 1 + len;
            }
            parts.join(" ")
        }
        6 => {
            let Some((mname, after_mname)) = read_name(buf, offset) else {
                return "invalid SOA record".to_string();
            };
            let Some((rname, after_rname)) = read_name(buf, after_mname) else {
                return "invalid SOA record".to_string();
            };
            if after_rname + 20 > buf.len() {
                return "invalid SOA record".to_string();
            }
            let word = |at: usize| u32::from_be_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
            format!(
                "{} {} {} {} {} {} {}",
                mname,
                rname,
                word(after_rname),
                word(after_rname + 4),
                word(after_rname + 8),
                word(after_rname + 12),
                word(after_rname + 16)
            )
        }
        257 => {
            if rdlen < 2 {
                return "invalid CAA record".to_string();
            }
            let flag = buf[offset];
            let tag_len = buf[offset + 1] as usize;
            if offset + 2 + tag_len > end {
                return "invalid CAA record".to_string();
            }
            let tag = String::from_utf8_lossy(&buf[offset + 2..offset + 2 + tag_len]).to_string();
            let value = String::from_utf8_lossy(&buf[offset + 2 + tag_len..end]).to_string();
            format!("{flag} {tag} \"{value}\"")
        }
        _ => {
            let mut out = String::new();
            for (index, byte) in buf[offset..end].iter().enumerate() {
                if index > 0 {
                    out.push(' ');
                }
                out.push_str(&format!("{byte:02X}"));
                if index >= 63 {
                    out.push_str(" ...");
                    break;
                }
            }
            format!("{} {}", type_name(rtype), out)
        }
    }
}
