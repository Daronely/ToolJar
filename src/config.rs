//! Persistent application configuration.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::theme::ThemeSettings;
use crate::tool::Tab;

/// A saved DNS preset.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DnsProfile {
    pub id: String,
    pub name: String,
    pub primary: String,
    #[serde(default)]
    pub secondary: String,
    #[serde(default)]
    pub notes: String,
    /// Built-in presets cannot be deleted, only edited into new copies.
    #[serde(default)]
    pub builtin: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsSettings {
    pub profiles: Vec<DnsProfile>,
    /// Id of the profile that was applied last.
    pub last_profile: Option<String>,
    /// Re-apply the last profile on startup.
    pub auto_connect: bool,
}

impl Default for DnsSettings {
    fn default() -> Self {
        Self { profiles: builtin_dns_profiles(), last_profile: None, auto_connect: false }
    }
}

/// Well known public resolvers, including a couple of regional ones.
pub fn builtin_dns_profiles() -> Vec<DnsProfile> {
    let p = |id: &str, name: &str, primary: &str, secondary: &str, notes: &str| DnsProfile {
        id: id.to_string(),
        name: name.to_string(),
        primary: primary.to_string(),
        secondary: secondary.to_string(),
        notes: notes.to_string(),
        builtin: true,
    };
    vec![
        p("cloudflare", "Cloudflare", "1.1.1.1", "1.0.0.1", "Fast, privacy focused"),
        p("google", "Google", "8.8.8.8", "8.8.4.4", "Reliable and widely reachable"),
        p("quad9", "Quad9", "9.9.9.9", "149.112.112.112", "Blocks known malware domains"),
        p("opendns", "OpenDNS", "208.67.222.222", "208.67.220.220", "Filtering and phishing protection"),
        p("adguard", "AdGuard", "94.140.14.14", "94.140.15.15", "Blocks ads and trackers"),
        p("shecan", "Shecan", "178.22.122.100", "185.51.200.2", "Iranian resolver, anti filtering"),
        p("electro", "Electro", "78.157.42.100", "78.157.42.101", "Iranian resolver, anti filtering"),
        p("cleanbrowsing", "CleanBrowsing", "185.228.168.9", "185.228.169.9", "Family friendly filtering"),
    ]
}

/// The user's identity, shown in Settings and on the dashboard.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UserProfile {
    pub display_name: String,
    pub github: String,
    pub website: String,
    pub bio: String,
}

impl Default for UserProfile {
    fn default() -> Self {
        Self {
            display_name: "Daronely".to_string(),
            github: "https://github.com/Daronely".to_string(),
            website: String::new(),
            bio: "Creator of ToolJar.".to_string(),
        }
    }
}

/// Behaviour of the floating system overlay.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlaySettings {
    pub enabled: bool,
    pub show_cpu: bool,
    pub show_memory: bool,
    pub show_temperature: bool,
    pub show_network: bool,
    pub show_disk: bool,
    pub opacity: f32,
    pub position: [f32; 2],
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            show_cpu: true,
            show_memory: true,
            show_temperature: true,
            show_network: true,
            show_disk: false,
            opacity: 0.92,
            position: [24.0, 24.0],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginSettings {
    /// Directory scanned for plugin libraries. Empty means `plugins` next to the executable.
    pub directory: String,
    /// Plugin file names that are installed but not loaded.
    pub disabled: Vec<String>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self { directory: String::new(), disabled: Vec::new() }
    }
}

/// Root configuration document.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeSettings,
    /// Tool ids the user starred.
    pub favorites: Vec<String>,
    /// Tool ids pinned to the dashboard quick access area.
    pub quick_access: Vec<String>,
    /// Most recently opened tools, newest first.
    pub recent: Vec<String>,
    /// Id of the tool open on the last run.
    pub last_tool: Option<String>,
    pub dns: DnsSettings,
    pub profile: UserProfile,
    pub overlay: OverlaySettings,
    pub plugins: PluginSettings,
    /// Show a confirmation before destructive actions.
    pub confirm_destructive: bool,
    /// Remember the clipboard history between runs.
    pub clipboard_history: bool,
    /// Refresh interval of the process list, in milliseconds.
    pub process_refresh_ms: u64,
    pub first_run: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemeSettings::default(),
            favorites: Vec::new(),
            quick_access: vec![
                "process-manager".to_string(),
                "dns-changer".to_string(),
                "file-hash".to_string(),
                "json-formatter".to_string(),
                "password-generator".to_string(),
                "screenshot".to_string(),
            ],
            recent: Vec::new(),
            last_tool: None,
            dns: DnsSettings::default(),
            profile: UserProfile::default(),
            overlay: OverlaySettings::default(),
            plugins: PluginSettings::default(),
            confirm_destructive: true,
            clipboard_history: true,
            process_refresh_ms: 1000,
            first_run: true,
        }
    }
}

impl AppConfig {
    /// `%APPDATA%\ToolJar\config.json` on Windows.
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ToolJar")
            .join("config.json")
    }

    /// Load the configuration, falling back to defaults when it is missing or broken.
    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<AppConfig>(&text) {
                Ok(mut cfg) => {
                    cfg.merge_builtin_dns();
                    cfg
                }
                Err(e) => {
                    eprintln!("ToolJar: config file is invalid ({e}); using defaults");
                    AppConfig::default()
                }
            },
            Err(_) => AppConfig::default(),
        }
    }

    /// Persist the configuration.
    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Make sure every built-in DNS preset exists after a config upgrade.
    fn merge_builtin_dns(&mut self) {
        for preset in builtin_dns_profiles() {
            if !self.dns.profiles.iter().any(|p| p.id == preset.id) {
                self.dns.profiles.push(preset);
            }
        }
    }

    pub fn is_favorite(&self, tool_id: &str) -> bool {
        self.favorites.iter().any(|id| id == tool_id)
    }

    pub fn toggle_favorite(&mut self, tool_id: &str) -> bool {
        if self.is_favorite(tool_id) {
            self.favorites.retain(|id| id != tool_id);
            false
        } else {
            self.favorites.push(tool_id.to_string());
            true
        }
    }

    pub fn toggle_quick_access(&mut self, tool_id: &str) -> bool {
        if self.quick_access.iter().any(|id| id == tool_id) {
            self.quick_access.retain(|id| id != tool_id);
            false
        } else {
            self.quick_access.push(tool_id.to_string());
            true
        }
    }

    pub fn note_recent(&mut self, tool_id: &str) {
        self.recent.retain(|id| id != tool_id);
        self.recent.insert(0, tool_id.to_string());
        self.recent.truncate(12);
    }

    /// Directory that holds plugin libraries.
    pub fn plugin_dir(&self) -> PathBuf {
        if self.plugins.directory.trim().is_empty() {
            default_plugin_dir()
        } else {
            PathBuf::from(&self.plugins.directory)
        }
    }
}

/// `plugins` folder next to the executable.
pub fn default_plugin_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("plugins")
}
