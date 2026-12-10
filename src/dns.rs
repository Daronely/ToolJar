//! DNS engine shared by the DNS Changer tool and the dashboard quick actions.
//!
//! Changing the system DNS needs administrator rights. ToolJar normally runs
//! as a normal user and re-launches itself elevated (`--apply-dns`) for the
//! few seconds the change takes, so the main window never runs with elevated
//! privileges.

use std::net::Ipv4Addr;
use std::time::Duration;

use crate::config::DnsProfile;

const TCPIP: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const TCPIP6: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces";
const NETWORK: &str =
    r"SYSTEM\CurrentControlSet\Control\Network\{4D36E972-E325-11CE-BFC1-08002BE10318}";

/// A network adapter with its current DNS configuration.
#[derive(Clone, Debug, Default)]
pub struct Adapter {
    pub guid: String,
    pub name: String,
    /// DNS servers currently configured (static or DHCP provided).
    pub servers: Vec<String>,
    /// True when the adapter uses DHCP supplied DNS.
    pub dhcp: bool,
    pub addresses: Vec<String>,
    pub connected: bool,
}

/// List the adapters Windows knows about, with their DNS configuration.
#[cfg(windows)]
pub fn adapters() -> Vec<Adapter> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(interfaces) = hklm.open_subkey_with_flags(TCPIP, KEY_READ) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for guid in interfaces.enum_keys().flatten() {
        let Ok(key) = interfaces.open_subkey_with_flags(&guid, KEY_READ) else { continue };

        let static_dns: String = key.get_value("NameServer").unwrap_or_default();
        let dhcp_dns: String = key.get_value("DhcpNameServer").unwrap_or_default();
        let dhcp: u32 = key.get_value("EnableDHCP").unwrap_or(0);
        let mut addresses: Vec<String> = key.get_value("IPAddress").unwrap_or_default();
        if addresses.is_empty() {
            let dhcp_ip: String = key.get_value("DhcpIPAddress").unwrap_or_default();
            if !dhcp_ip.is_empty() {
                addresses.push(dhcp_ip);
            }
        }

        let conn_path = format!(r"{NETWORK}\{guid}\Connection");
        let (name, connected) = match hklm.open_subkey_with_flags(&conn_path, KEY_READ) {
            Ok(conn) => {
                let name: String = conn.get_value("Name").unwrap_or_default();
                let state: u32 = conn.get_value("MediaConnectState").unwrap_or(0);
                (name, state == 2)
            }
            Err(_) => (String::new(), false),
        };
        if name.is_empty() {
            continue;
        }

        let servers = if !static_dns.trim().is_empty() {
            split_servers(&static_dns)
        } else {
            split_servers(&dhcp_dns)
        };

        out.push(Adapter {
            guid,
            name,
            servers,
            dhcp: dhcp != 0,
            addresses,
            connected,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(not(windows))]
pub fn adapters() -> Vec<Adapter> {
    Vec::new()
}

fn split_servers(value: &str) -> Vec<String> {
    value
        .split([',', ' ', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Every DNS server currently configured on the machine.
pub fn current_servers() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for adapter in adapters() {
        if !adapter.connected {
            continue;
        }
        for server in adapter.servers {
            if !out.contains(&server) {
                out.push(server);
            }
        }
    }
    out
}

/// True when the process runs with administrator rights.
#[cfg(windows)]
pub fn is_elevated() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Re-launch ToolJar elevated, wait for it and return its exit code.
#[cfg(windows)]
pub fn run_elevated(args: &[String]) -> Result<u32, String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_w: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let params = args
        .iter()
        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() })
        .collect::<Vec<_>>()
        .join(" ");
    let params_w: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(exe_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: SW_HIDE.0 as i32,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map_err(|e| format!("elevation was refused or failed: {e}"))?;
        if info.hProcess.is_invalid() {
            return Ok(0);
        }
        WaitForSingleObject(info.hProcess, 30_000);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = windows::Win32::Foundation::CloseHandle(info.hProcess);
        Ok(code)
    }
}

#[cfg(not(windows))]
pub fn run_elevated(_args: &[String]) -> Result<u32, String> {
    Err("elevation is only supported on Windows".to_string())
}

/// Start a second, elevated copy of ToolJar without waiting for it.
#[cfg(windows)]
pub fn spawn_elevated(args: &[String]) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_w: Vec<u16> = exe.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let params = args.join(" ");
    let params_w: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(exe_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0 as i32,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map_err(|e| format!("elevation was refused or failed: {e}"))?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn spawn_elevated(_args: &[String]) -> Result<(), String> {
    Err("elevation is only supported on Windows".to_string())
}

/// Apply a DNS configuration. `guids` selects adapters, empty means every
/// connected adapter. The call transparently elevates when needed.
pub fn apply_servers(primary: &str, secondary: &str, guids: &[String]) -> Result<String, String> {
    validate_server(primary)?;
    if !secondary.trim().is_empty() {
        validate_server(secondary)?;
    }
    let args = vec![
        "--apply-dns".to_string(),
        primary.trim().to_string(),
        secondary.trim().to_string(),
        if guids.is_empty() { "all".to_string() } else { guids.join(",") },
    ];
    run_dns_command(args, || write_dns(primary, secondary, guids))
}

/// Switch the selected adapters back to DHCP supplied DNS.
pub fn reset_to_automatic(guids: &[String]) -> Result<String, String> {
    let args = vec![
        "--reset-dns".to_string(),
        if guids.is_empty() { "all".to_string() } else { guids.join(",") },
    ];
    run_dns_command(args, || write_dns("", "", guids))
}

fn run_dns_command(args: Vec<String>, direct: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    if is_elevated() {
        return direct();
    }
    let code = run_elevated(&args)?;
    if code == 0 {
        Ok("DNS updated".to_string())
    } else {
        Err(format!("the elevated helper failed (exit code {code})"))
    }
}

/// Entry point used by `main.rs` when ToolJar is started with `--apply-dns`
/// or `--reset-dns`. Returns the process exit code.
pub fn cli_apply(args: &[String]) -> i32 {
    let result = match args.first().map(|s| s.as_str()) {
        Some("--apply-dns") => {
            let primary = args.get(1).cloned().unwrap_or_default();
            let secondary = args.get(2).cloned().unwrap_or_default();
            let guids = parse_guids(args.get(3));
            write_dns(&primary, &secondary, &guids)
        }
        Some("--reset-dns") => {
            let guids = parse_guids(args.get(1));
            write_dns("", "", &guids)
        }
        _ => Err("unknown DNS command".to_string()),
    };
    match result {
        Ok(msg) => {
            eprintln!("ToolJar: {msg}");
            0
        }
        Err(e) => {
            eprintln!("ToolJar: DNS change failed: {e}");
            1
        }
    }
}

fn parse_guids(value: Option<&String>) -> Vec<String> {
    match value {
        Some(v) if v != "all" && !v.trim().is_empty() => v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => Vec::new(),
    }
}

fn validate_server(server: &str) -> Result<(), String> {
    let s = server.trim();
    if s.is_empty() {
        return Err("DNS server address is empty".to_string());
    }
    if s.parse::<Ipv4Addr>().is_ok() || s.parse::<std::net::Ipv6Addr>().is_ok() {
        Ok(())
    } else {
        Err(format!("{s} is not a valid IP address"))
    }
}

/// Write the DNS configuration. Must run elevated.
#[cfg(windows)]
fn write_dns(primary: &str, secondary: &str, guids: &[String]) -> Result<String, String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_SET_VALUE, KEY_READ};
    use winreg::RegKey;

    let all = adapters();
    let targets: Vec<Adapter> = if guids.is_empty() {
        all.iter().filter(|a| a.connected).cloned().collect()
    } else {
        all.iter().filter(|a| guids.iter().any(|g| g == &a.guid)).cloned().collect()
    };
    if targets.is_empty() {
        return Err("no network adapter found to configure".to_string());
    }

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let value = if secondary.trim().is_empty() {
        primary.trim().to_string()
    } else {
        format!("{},{}", primary.trim(), secondary.trim())
    };
    let mut errors = Vec::new();

    for adapter in &targets {
        // Registry write keeps the setting across reconnects.
        for base in [TCPIP, TCPIP6] {
            let path = format!(r"{base}\{}", adapter.guid);
            match hklm.open_subkey_with_flags(&path, KEY_READ | KEY_SET_VALUE) {
                Ok(key) => {
                    if primary.trim().is_empty() {
                        let _ = key.delete_value("NameServer");
                    } else if let Err(e) = key.set_value("NameServer", &value) {
                        errors.push(format!("{}: {e}", adapter.name));
                    }
                }
                Err(_) => continue,
            }
        }

        // netsh applies the change immediately and notifies the TCP/IP stack.
        let name = &adapter.name;
        let commands: Vec<Vec<&str>> = if primary.trim().is_empty() {
            vec![vec!["interface", "ip", "set", "dnsservers", "name=", "source=dhcp"]]
        } else {
            let mut v = vec![vec!["interface", "ip", "set", "dns", "name=", "static", primary.trim(), "primary"]];
            if !secondary.trim().is_empty() {
                v.push(vec!["interface", "ip", "add", "dns", "name=", secondary.trim(), "index=2"]);
            }
            v
        };
        for mut command in commands {
            // `name=` needs the adapter name in the same argument. It is quoted
            // because adapter names such as "Wi-Fi 2" contain spaces.
            let mut argv: Vec<String> = command.drain(..).map(|s| s.to_string()).collect();
            if let Some(slot) = argv.iter_mut().find(|a| a.as_str() == "name=") {
                *slot = format!("name=\"{name}\"");
            }
            match std::process::Command::new("netsh").args(&argv).output() {
                Ok(output) => {
                    if !output.status.success() {
                        let message = String::from_utf8_lossy(&output.stdout);
                        let message = message.trim();
                        errors.push(format!(
                            "{}: netsh failed{}",
                            adapter.name,
                            if message.is_empty() { String::new() } else { format!(" ({message})") }
                        ));
                    }
                }
                Err(e) => errors.push(format!("netsh: {e}")),
            }
        }
    }

    let _ = flush();

    if errors.is_empty() {
        Ok(format!("DNS updated on {} adapter(s)", targets.len()))
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(not(windows))]
fn write_dns(_primary: &str, _secondary: &str, _guids: &[String]) -> Result<String, String> {
    Err("changing the DNS is only supported on Windows".to_string())
}

/// Clear the Windows DNS resolver cache.
pub fn flush() -> Result<String, String> {
    let output = std::process::Command::new("ipconfig")
        .arg("/flushdns")
        .output()
        .map_err(|e| format!("cannot run ipconfig: {e}"))?;
    if output.status.success() {
        Ok("DNS cache flushed".to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Measure the latency of a list of DNS servers (ICMP with a TCP fallback).
/// Results keep the input order; `None` means the server did not answer.
pub fn benchmark(servers: &[String], attempts: u32) -> Vec<(String, Option<f32>)> {
    let attempts = attempts.clamp(1, 5);
    let handles: Vec<_> = servers
        .iter()
        .map(|server| {
            let server = server.clone();
            std::thread::spawn(move || {
                let mut samples = Vec::new();
                for _ in 0..attempts {
                    if let Some(ms) = probe(&server) {
                        samples.push(ms);
                    }
                }
                let avg = if samples.is_empty() {
                    None
                } else {
                    Some(samples.iter().sum::<f32>() / samples.len() as f32)
                };
                (server, avg)
            })
        })
        .collect();
    handles.into_iter().filter_map(|h| h.join().ok()).collect()
}

/// Single latency probe: ICMP first, then a TCP handshake on port 53.
pub fn probe(server: &str) -> Option<f32> {
    if let Ok(ip) = crate::icmp::resolve_v4(server) {
        if let Ok(reply) = crate::icmp::ping(ip, 64, 900) {
            if reply.success() {
                return Some(reply.rtt_ms as f32);
            }
        }
        if let Some(ms) = crate::net::tcp_latency(std::net::IpAddr::V4(ip), 53, Duration::from_millis(900)) {
            return Some(ms);
        }
    }
    crate::net::best_latency_ms(server, &[53], Duration::from_millis(900))
}

/// Apply a saved profile to every connected adapter.
pub fn apply_profile(profile: &DnsProfile, guids: &[String]) -> Result<String, String> {
    apply_servers(&profile.primary, &profile.secondary, guids)
}
