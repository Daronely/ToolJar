//! Small networking helpers shared by the Network tab and the DNS engine.

use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Resolve a host name into IP addresses (IPv4 first).
pub fn resolve(host: &str) -> Result<Vec<IpAddr>, String> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let addrs = (host, 0u16)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {host}: {e}"))?
        .map(|a| a.ip())
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(format!("{host} did not resolve to any address"));
    }
    let mut v4: Vec<IpAddr> = addrs.iter().copied().filter(|a| a.is_ipv4()).collect();
    let v6: Vec<IpAddr> = addrs.iter().copied().filter(|a| a.is_ipv6()).collect();
    v4.extend(v6);
    v4.dedup();
    Ok(v4)
}

/// Open a TCP connection and return how long the handshake took.
pub fn tcp_connect(ip: IpAddr, port: u16, timeout: Duration) -> Result<Duration, String> {
    let addr = SocketAddr::new(ip, port);
    let start = Instant::now();
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(stream) => {
            drop(stream);
            Ok(start.elapsed())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Latency of a TCP handshake in milliseconds, or `None` when it failed.
pub fn tcp_latency(ip: IpAddr, port: u16, timeout: Duration) -> Option<f32> {
    tcp_connect(ip, port, timeout).ok().map(|d| d.as_secs_f32() * 1000.0)
}

/// Check whether a TCP port is open.
pub fn port_open(host: &str, port: u16, timeout: Duration) -> Result<bool, String> {
    let addrs = resolve(host)?;
    for ip in addrs {
        if tcp_connect(ip, port, timeout).is_ok() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Latency probe used when ICMP is unavailable (UDP/TCP fallback).
pub fn best_latency_ms(host: &str, ports: &[u16], timeout: Duration) -> Option<f32> {
    let addrs = resolve(host).ok()?;
    let mut best: Option<f32> = None;
    for ip in addrs {
        for port in ports {
            if let Some(ms) = tcp_latency(ip, *port, timeout) {
                best = Some(best.map_or(ms, |b| b.min(ms)));
            }
        }
        if best.is_some() {
            break;
        }
    }
    best
}

/// A user agent that identifies ToolJar to public endpoints.
pub fn user_agent() -> String {
    format!("ToolJar/{}", env!("CARGO_PKG_VERSION"))
}

/// Blocking HTTP client used by the tools that need the internet.
pub fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .user_agent(&user_agent())
        .build()
}
