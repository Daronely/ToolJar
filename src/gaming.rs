//! Shared gaming helpers: library detection, launching, process tuning, power
//! plans and GPU sensors.
//!
//! Everything in this module is local. Detection reads the manifest files the
//! launchers already keep on disk, so no network access and no third party
//! API is involved.

use std::path::{Path, PathBuf};

use crate::config::{GameEntry, GameProfile};

/// A game found by one of the launcher scanners.
#[derive(Clone, Debug, Default)]
pub struct DetectedGame {
    pub id: String,
    pub name: String,
    pub launch: String,
    pub install_dir: String,
    pub source: String,
}

// ------------------------------------------------------------------ detection

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.exists())
}

fn program_files() -> Vec<PathBuf> {
    ["ProgramFiles(x86)", "ProgramFiles", "ProgramW6432"]
        .iter()
        .filter_map(|v| env_path(v))
        .collect()
}

fn program_data() -> Vec<PathBuf> {
    ["ProgramData"].iter().filter_map(|v| env_path(v)).collect()
}

/// Read a file, returning an empty string when it cannot be read.
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// Very small Valve KeyValues reader: returns the value that follows `"key"`.
fn vdf_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let index = text.find(&needle)? + needle.len();
    let rest = &text[index..];
    let start = rest.find('"')? + 1;
    let end = rest[start..].find('"')? + start;
    Some(&rest[start..end])
}

/// Every Steam library folder, taken from `libraryfolders.vdf`.
fn steam_libraries() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in program_files() {
        let vdf = base.join("Steam").join("steamapps").join("libraryfolders.vdf");
        if !vdf.exists() {
            continue;
        }
        let text = read(&vdf);
        for line in text.lines() {
            let line = line.trim();
            if !line.starts_with("\"path\"") {
                continue;
            }
            if let Some(value) = line.split('"').nth(3) {
                let path = PathBuf::from(value.replace("\\\\", "\\"));
                if path.exists() {
                    out.push(path);
                }
            }
        }
        out.push(base.join("Steam"));
    }
    out
}

fn detect_steam() -> Vec<DetectedGame> {
    let mut out = Vec::new();
    for library in steam_libraries() {
        let apps = library.join("steamapps");
        let Ok(entries) = std::fs::read_dir(&apps) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            let text = read(&path);
            let Some(app_id) = name.trim_start_matches("appmanifest_").strip_suffix(".acf") else { continue };
            let title = vdf_value(&text, "name").unwrap_or(app_id).to_string();
            let install = vdf_value(&text, "installdir").unwrap_or_default().to_string();
            out.push(DetectedGame {
                id: format!("steam:{app_id}"),
                name: title,
                launch: format!("steam://rungameid/{app_id}"),
                install_dir: apps.join("common").join(&install).to_string_lossy().to_string(),
                source: "Steam".to_string(),
            });
        }
    }
    out
}

fn detect_epic() -> Vec<DetectedGame> {
    let mut out = Vec::new();
    for base in program_data() {
        let manifests = base.join("Epic").join("EpicGamesLauncher").join("Data").join("Manifests");
        let Ok(entries) = std::fs::read_dir(&manifests) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().map(|e| e != "item").unwrap_or(true) {
                continue;
            }
            let text = read(&path);
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            let name = json.get("DisplayName").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let app = json.get("AppName").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let location = json.get("InstallLocation").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            if name.is_empty() || app.is_empty() {
                continue;
            }
            out.push(DetectedGame {
                id: format!("epic:{app}"),
                name,
                launch: format!("com.epicgames.launcher://apps/{app}?action=launch&silent=true"),
                install_dir: location,
                source: "Epic".to_string(),
            });
        }
    }
    out
}

#[cfg(windows)]
fn detect_registry_games() -> Vec<DetectedGame> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    let mut out = Vec::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);

    // GOG Galaxy keeps one key per installed game.
    for root in [r"SOFTWARE\GOG.com\Games", r"SOFTWARE\WOW6432Node\GOG.com\Games"] {
        let Ok(key) = hklm.open_subkey_with_flags(root, KEY_READ) else { continue };
        for name in key.enum_keys().flatten() {
            let Ok(game) = key.open_subkey_with_flags(&name, KEY_READ) else { continue };
            let title: String = game.get_value("gameName").unwrap_or_default();
            let path: String = game.get_value("path").unwrap_or_default();
            let exe: String = game.get_value("exe").unwrap_or_default();
            if title.is_empty() {
                continue;
            }
            let launch = if exe.is_empty() { path.clone() } else { format!("{path}\\{exe}") };
            out.push(DetectedGame {
                id: format!("gog:{name}"),
                name: title,
                launch,
                install_dir: path,
                source: "GOG".to_string(),
            });
        }
    }

    // Ubisoft Connect stores the install directory per game id.
    for root in [
        r"SOFTWARE\Ubisoft\Launcher\Installs",
        r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs",
    ] {
        let Ok(key) = hklm.open_subkey_with_flags(root, KEY_READ) else { continue };
        for name in key.enum_keys().flatten() {
            let Ok(game) = key.open_subkey_with_flags(&name, KEY_READ) else { continue };
            let dir: String = game.get_value("InstallDir").unwrap_or_default();
            if dir.is_empty() {
                continue;
            }
            let title = Path::new(&dir)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| name.clone());
            out.push(DetectedGame {
                id: format!("ubisoft:{name}"),
                name: title,
                launch: format!("uplay://launch/{name}/0"),
                install_dir: dir,
                source: "Ubisoft".to_string(),
            });
        }
    }
    out
}

#[cfg(not(windows))]
fn detect_registry_games() -> Vec<DetectedGame> {
    Vec::new()
}

/// Riot titles are installed side by side under a single folder.
fn detect_riot() -> Vec<DetectedGame> {
    let mut out = Vec::new();
    let mut roots: Vec<PathBuf> = vec![PathBuf::from("C:\\Riot Games")];
    for base in program_files() {
        roots.push(base.join("Riot Games"));
    }
    let known = [
        ("League of Legends", "LeagueClient.exe"),
        ("VALORANT", "VALORANT.exe"),
        ("Teamfight Tactics", "LeagueClient.exe"),
    ];
    for root in roots {
        if !root.exists() {
            continue;
        }
        for (title, exe) in known {
            let dir = root.join(title);
            if dir.exists() {
                out.push(DetectedGame {
                    id: format!("riot:{}", title.to_lowercase().replace(' ', "-")),
                    name: title.to_string(),
                    launch: format!("\"{}\"", dir.join(exe).display()),
                    install_dir: dir.to_string_lossy().to_string(),
                    source: "Riot".to_string(),
                });
            }
        }
    }
    out
}

/// Scan every supported launcher. Safe to call from a background thread.
pub fn detect() -> Vec<DetectedGame> {
    let mut out = Vec::new();
    out.extend(detect_steam());
    out.extend(detect_epic());
    out.extend(detect_registry_games());
    out.extend(detect_riot());
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.dedup_by(|a, b| a.id == b.id);
    out
}

static DETECTED: std::sync::OnceLock<std::sync::Mutex<Option<Vec<DetectedGame>>>> = std::sync::OnceLock::new();

/// The detected games, scanned once per run.
pub fn detected() -> Vec<DetectedGame> {
    let cell = DETECTED.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(detect());
    }
    guard.as_ref().cloned().unwrap_or_default()
}

/// Drop the cached scan so the next call reads the launchers again.
pub fn rescan() {
    let cell = DETECTED.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

/// The library shown by the gaming tools: detected games merged with the
/// entries saved in the configuration.
pub fn library(stored: &[GameEntry]) -> Vec<GameEntry> {
    merge(stored, &detected())
}

/// Merge the detected games with the entries stored in the configuration.
/// Manual entries and user edits always win.
pub fn merge(stored: &[GameEntry], detected: &[DetectedGame]) -> Vec<GameEntry> {
    let mut out: Vec<GameEntry> = Vec::new();
    for game in detected {
        if let Some(existing) = stored.iter().find(|e| e.id == game.id) {
            let mut entry = existing.clone();
            if entry.name.trim().is_empty() {
                entry.name = game.name.clone();
            }
            if entry.launch.trim().is_empty() {
                entry.launch = game.launch.clone();
            }
            if entry.install_dir.trim().is_empty() {
                entry.install_dir = game.install_dir.clone();
            }
            if entry.source.trim().is_empty() {
                entry.source = game.source.clone();
            }
            out.push(entry);
        } else {
            out.push(GameEntry {
                id: game.id.clone(),
                name: game.name.clone(),
                launch: game.launch.clone(),
                install_dir: game.install_dir.clone(),
                source: game.source.clone(),
                ..Default::default()
            });
        }
    }
    for entry in stored {
        if !out.iter().any(|e| e.id == entry.id) {
            out.push(entry.clone());
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

// ------------------------------------------------------------------ launching

/// Start a game. Launcher URIs and executables are both supported.
pub fn launch(entry: &GameEntry) -> Result<(), String> {
    let target = entry.launch.trim();
    if target.is_empty() {
        return Err("this game has no launch target".to_string());
    }
    if target.contains("://") {
        return open::that_detached(target).map_err(|e| format!("could not start the launcher: {e}"));
    }
    let cleaned = target.trim_matches('"');
    let path = Path::new(cleaned);
    if path.exists() {
        let mut command = std::process::Command::new(path);
        if let Some(parent) = path.parent() {
            command.current_dir(parent);
        }
        return command
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("could not start {}: {e}", path.display()));
    }
    // Fall back to the shell, which resolves App Paths entries.
    open::that_detached(cleaned).map_err(|e| format!("could not start {cleaned}: {e}"))
}

/// Unix timestamp in seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ------------------------------------------------------------ process control

/// Priority classes understood by the gaming profiles.
pub fn priority_classes() -> [&'static str; 4] {
    ["Normal", "AboveNormal", "High", "Realtime"]
}

#[cfg(windows)]
fn open_process(pid: u32, access: u32) -> Result<windows::Win32::Foundation::HANDLE, String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_ACCESS_RIGHTS};
    let handle = unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(access), false, pid) }
        .map_err(|e| format!("cannot open process {pid}: {e}"))?;
    if handle.is_invalid() {
        unsafe { CloseHandle(handle) };
        return Err(format!("cannot open process {pid}"));
    }
    Ok(handle)
}

/// Change the priority class of a process.
#[cfg(windows)]
pub fn set_priority(pid: u32, priority: &str) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
        PROCESS_SET_INFORMATION, REALTIME_PRIORITY_CLASS,
    };

    let class = match priority {
        "AboveNormal" => ABOVE_NORMAL_PRIORITY_CLASS,
        "High" => HIGH_PRIORITY_CLASS,
        "Realtime" => REALTIME_PRIORITY_CLASS,
        _ => NORMAL_PRIORITY_CLASS,
    };
    let handle = open_process(pid, PROCESS_SET_INFORMATION.0)?;
    let result = unsafe { SetPriorityClass(handle, class) };
    unsafe { CloseHandle(handle) };
    result.map_err(|e| format!("could not change the priority: {e}"))
}

#[cfg(not(windows))]
pub fn set_priority(_pid: u32, _priority: &str) -> Result<(), String> {
    Err("changing the priority is only supported on Windows".to_string())
}

/// Restrict a process to the first `cores` logical processors.
#[cfg(windows)]
pub fn set_affinity(pid: u32, cores: u32) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{SetProcessAffinityMask, PROCESS_SET_INFORMATION};

    let logical = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    let cores = cores.clamp(1, logical);
    let mask: usize = if cores >= 64 { usize::MAX } else { (1usize << cores) - 1 };
    let handle = open_process(pid, PROCESS_SET_INFORMATION.0)?;
    let result = unsafe { SetProcessAffinityMask(handle, mask) };
    unsafe { CloseHandle(handle) };
    result.map_err(|e| format!("could not change the CPU affinity: {e}"))
}

#[cfg(not(windows))]
pub fn set_affinity(_pid: u32, _cores: u32) -> Result<(), String> {
    Err("changing the CPU affinity is only supported on Windows".to_string())
}

#[cfg(windows)]
fn for_each_thread(pid: u32, mut f: impl FnMut(windows::Win32::Foundation::HANDLE) -> u32) -> Result<usize, String> {
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::Threading::{OpenThread, THREAD_SUSPEND_RESUME};

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map_err(|e| e.to_string())?;
        if snapshot == INVALID_HANDLE_VALUE {
            return Err("could not list the threads".to_string());
        }
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut count = 0usize;
        if Thread32First(snapshot, &mut entry).is_ok() {
            loop {
                if entry.th32OwnerProcessID == pid {
                    if let Ok(thread) = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) {
                        if !thread.is_invalid() {
                            f(thread);
                            CloseHandle(thread);
                            count += 1;
                        }
                    }
                }
                if Thread32Next(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        Ok(count)
    }
}

/// Freeze every thread of a process.
#[cfg(windows)]
pub fn suspend(pid: u32) -> Result<(), String> {
    use windows::Win32::System::Threading::SuspendThread;
    let count = for_each_thread(pid, |thread| unsafe { SuspendThread(thread) })?;
    if count == 0 {
        return Err("no thread could be suspended".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn suspend(_pid: u32) -> Result<(), String> {
    Err("suspending a process is only supported on Windows".to_string())
}

/// Resume a previously frozen process.
#[cfg(windows)]
pub fn resume(pid: u32) -> Result<(), String> {
    use windows::Win32::System::Threading::ResumeThread;
    let count = for_each_thread(pid, |thread| unsafe { ResumeThread(thread) })?;
    if count == 0 {
        return Err("no thread could be resumed".to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn resume(_pid: u32) -> Result<(), String> {
    Err("resuming a process is only supported on Windows".to_string())
}

/// Process id of a running executable, matched on the file name.
pub fn find_process(exe: &str) -> Option<u32> {
    let wanted = Path::new(exe)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| exe.to_lowercase());
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
    sys.processes()
        .values()
        .find(|p| p.name().to_string_lossy().to_lowercase() == wanted)
        .map(|p| p.pid().as_u32())
}

/// Executable name of a game entry, when it launches a file directly.
pub fn executable_of(entry: &GameEntry) -> Option<String> {
    let target = entry.launch.trim().trim_matches('"');
    if target.contains("://") {
        return None;
    }
    Path::new(target).file_name().map(|n| n.to_string_lossy().to_string())
}

// ------------------------------------------------------------------ power plan

/// Available power plans as `(guid, name)`.
pub fn power_plans() -> Vec<(String, String)> {
    let Ok(output) = std::process::Command::new("powercfg").arg("/list").output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(start) = line.find(':') else { continue };
        let rest = line[start + 1..].trim();
        let Some(guid) = rest.split_whitespace().next() else { continue };
        let name = rest
            .split_once('(')
            .and_then(|(_, tail)| tail.rsplit_once(')').map(|(name, _)| name.to_string()))
            .unwrap_or_default();
        if guid.len() == 36 {
            out.push((guid.to_string(), name));
        }
    }
    out
}

/// GUID of the active power plan.
pub fn active_power_plan() -> Option<String> {
    let Ok(output) = std::process::Command::new("powercfg").arg("/getactivescheme").output() else {
        return None;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let start = text.find(':')? + 1;
    text[start..].split_whitespace().next().map(|s| s.to_string())
}

/// Activate a power plan by GUID.
pub fn set_power_plan(guid: &str) -> Result<(), String> {
    if guid.trim().is_empty() {
        return Err("no power plan selected".to_string());
    }
    let output = std::process::Command::new("powercfg")
        .args(["/setactive", guid.trim()])
        .output()
        .map_err(|e| format!("cannot run powercfg: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

// ------------------------------------------------------------------------- GPU

#[derive(Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    pub memory_mb: u64,
    pub driver: String,
    pub usage: Option<f32>,
}

/// Read the installed adapters and, when Windows exposes them, the engine load.
pub fn gpu_info() -> Vec<GpuInfo> {
    #[cfg(windows)]
    {
        #[derive(serde::Deserialize)]
        struct Adapter {
            #[serde(rename = "Name")]
            name: String,
            #[serde(rename = "AdapterRAM")]
            ram: Option<u32>,
            #[serde(rename = "DriverVersion")]
            driver: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Engine {
            #[serde(rename = "UtilizationPercentage")]
            utilization: u64,
        }

        let mut out: Vec<GpuInfo> = crate::hwmon::cimv2_query::<Adapter>(
            "SELECT Name, AdapterRAM, DriverVersion FROM Win32_VideoController",
        )
        .unwrap_or_default()
        .into_iter()
        .map(|a| GpuInfo {
            name: a.name,
            memory_mb: a.ram.unwrap_or(0) as u64 / (1024 * 1024),
            driver: a.driver.unwrap_or_default(),
            usage: None,
        })
        .collect();

        // The engine counters work without elevation and are the only usage
        // source Windows offers to a normal user.
        if let Ok(engines) = crate::hwmon::cimv2_query::<Engine>(
            "SELECT UtilizationPercentage FROM Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine",
        ) {
            let total: u64 = engines.iter().map(|e| e.utilization).sum();
            if !out.is_empty() {
                out[0].usage = Some((total as f32).clamp(0.0, 100.0));
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

// --------------------------------------------------------------- profile apply

/// Result of applying a gaming profile.
#[derive(Clone, Debug, Default)]
pub struct BoostReport {
    pub applied: Vec<String>,
    pub failed: Vec<String>,
}

/// Apply the tuning of a profile to a running game process.
pub fn apply_profile(profile: &GameProfile, pid: u32) -> BoostReport {
    let mut report = BoostReport::default();
    match set_priority(pid, &profile.priority) {
        Ok(()) => report.applied.push(format!("priority set to {}", profile.priority)),
        Err(e) => report.failed.push(e),
    }
    if profile.affinity_cores > 0 {
        match set_affinity(pid, profile.affinity_cores) {
            Ok(()) => report.applied.push(format!("limited to {} core(s)", profile.affinity_cores)),
            Err(e) => report.failed.push(e),
        }
    }
    if !profile.power_plan.is_empty() {
        match set_power_plan(&profile.power_plan) {
            Ok(()) => report.applied.push("power plan switched".to_string()),
            Err(e) => report.failed.push(e),
        }
    }
    for name in &profile.suspend {
        match find_process(name) {
            Some(target) => match suspend(target) {
                Ok(()) => report.applied.push(format!("suspended {name}")),
                Err(e) => report.failed.push(format!("{name}: {e}")),
            },
            None => {}
        }
    }
    for name in &profile.kill {
        match find_process(name) {
            Some(target) => {
                let mut sys = sysinfo::System::new();
                sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
                if let Some(process) = sys.process(sysinfo::Pid::from_u32(target)) {
                    if process.kill() {
                        report.applied.push(format!("closed {name}"));
                    } else {
                        report.failed.push(format!("could not close {name}"));
                    }
                }
            }
            None => {}
        }
    }
    report
}

/// Total size of a directory tree. Returns bytes.
pub fn dir_size(path: &Path, limit: usize) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    let mut visited = 0usize;
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else { continue };
        for entry in entries.flatten() {
            visited += 1;
            if visited > limit {
                return total;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    total
}
