//! ICMP echo support (Windows `IcmpSendEcho`).
//!
//! The Windows API is used instead of raw sockets so the tools work without
//! administrator rights.

use std::net::Ipv4Addr;

#[derive(Clone, Copy, Debug)]
pub struct IcmpReply {
    pub from: Ipv4Addr,
    pub rtt_ms: u32,
    pub ttl: u8,
    /// Windows ICMP status code (0 = success, 11013 = TTL expired in transit).
    pub status: u32,
}

impl IcmpReply {
    pub fn success(&self) -> bool {
        self.status == 0
    }

    /// Human readable status, used by the ping and traceroute tools.
    pub fn status_text(&self) -> &'static str {
        match self.status {
            0 => "Success",
            11001 => "Buffer too small",
            11002 => "Destination network unreachable",
            11003 => "Destination host unreachable",
            11004 => "Destination protocol unreachable",
            11005 => "Destination port unreachable",
            11006 => "No resources",
            11007 => "Bad option",
            11008 => "Hardware error",
            11009 => "Packet too big",
            11010 => "Request timed out",
            11011 => "Bad request",
            11012 => "Bad route",
            11013 => "TTL expired in transit",
            11014 => "Parameter problem",
            11015 => "Source quench",
            11016 => "Option too big",
            11017 => "Bad destination",
            11018 => "Address deleted",
            11019 => "Spec is invalid",
            11020 => "Address is invalid",
            11021 => "Source on invalid route",
            11022 => "Source isolated",
            11023 => "Network unreachable",
            11024 => "Host unreachable",
            11025 => "Host isolated",
            11026 => "Network unreachable for type of service",
            11027 => "Host unreachable for type of service",
            11028 => "Packet filtered",
            11029 => "Host precedence violation",
            11030 => "Precedence cutoff",
            11031 => "Destination host administratively prohibited",
            11032 => "Host unreachable for this precedence",
            11033 => "Prohibited",
            11034 => "Host unreachable because of precedence",
            11035 => "Precedence cutoff in effect",
            11036 => "Source quench for precedence",
            11037 => "Timeout",
            11038 => "TTL expired reassembly",
            11039 => "Parameter problem pointer",
            11040 => "Parameter problem missing option",
            11041 => "Parameter problem bad length",
            11042 => "Parameter problem truncated",
            11043 => "Parameter problem unspecified",
            11044 => "Timeout",
            11045 => "Invalid source",
            11046 => "Source routed failed",
            11047 => "Destination unreachable",
            11048 => "Time exceeded",
            11049 => "Parameter problem",
            11050 => "Destination unreachable",
            _ => "Unknown error",
        }
    }
}

/// Send a single ICMP echo request.
#[cfg(windows)]
pub fn ping(ip: Ipv4Addr, ttl: u8, timeout_ms: u32) -> Result<IcmpReply, String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION,
    };

    unsafe {
        let handle = IcmpCreateFile().map_err(|e| format!("cannot open ICMP handle: {e}"))?;
        let payload = [0u8; 32];
        let options = IP_OPTION_INFORMATION {
            Ttl: ttl,
            Tos: 0,
            Flags: 0,
            OptionsSize: 0,
            OptionsData: std::ptr::null_mut(),
        };
        let mut buffer = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + 128];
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
        Ok(IcmpReply {
            from: Ipv4Addr::from(reply.Address.to_ne_bytes()),
            rtt_ms: reply.RoundTripTime,
            ttl: reply.Options.Ttl,
            status: reply.Status,
        })
    }
}

/// Non Windows fallback: measure a TCP handshake instead of ICMP.
#[cfg(not(windows))]
pub fn ping(ip: Ipv4Addr, ttl: u8, timeout_ms: u32) -> Result<IcmpReply, String> {
    let _ = ttl;
    let ms = crate::net::tcp_latency(std::net::IpAddr::V4(ip), 53, std::time::Duration::from_millis(u64::from(timeout_ms.max(200))))
        .ok_or_else(|| "request timed out".to_string())?;
    Ok(IcmpReply { from: ip, rtt_ms: ms as u32, ttl: 64, status: 0 })
}

/// Resolve a host to its first IPv4 address.
pub fn resolve_v4(host: &str) -> Result<Ipv4Addr, String> {
    let addrs = crate::net::resolve(host)?;
    addrs
        .into_iter()
        .find_map(|a| match a {
            std::net::IpAddr::V4(v4) => Some(v4),
            _ => None,
        })
        .ok_or_else(|| format!("{host} has no IPv4 address"))
}
