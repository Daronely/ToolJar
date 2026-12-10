//! Plugin system.
//!
//! ToolJar can be extended with native plugins. A plugin is a shared library
//! (`.dll` on Windows, `.so` on Linux) that exports a single symbol:
//!
//! ```c
//! const PluginEntry* tooljar_plugin_init(void);
//! ```
//!
//! The entry point returns a description of the plugin together with an array
//! of tool vtables. The ABI is plain C so plugins can be written in any
//! language that can call egui through the `HostApi`; the `plugin-api` crate
//! in this repository provides ready made Rust bindings and a
//! `declare_plugin!` macro.
//!
//! Libraries are loaded once at start-up and are never unloaded, which keeps
//! the tool vtables valid for the lifetime of the process.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};

use crate::tool::{Tab, Tool, ToolInfo};

/// ABI version. Plugins must report the same version to be loaded.
pub const API_VERSION: u32 = 1;

/// Function table exported by the host for plugin use.
#[repr(C)]
pub struct HostApi {
    pub api_version: u32,
    /// 0 = info, 1 = warning, 2 = error.
    pub log: unsafe extern "C" fn(level: u32, message: *const c_char),
    /// Opens a URL or file with the system default handler.
    pub open_url: unsafe extern "C" fn(url: *const c_char),
}

/// Vtable describing a single tool inside a plugin.
///
/// The string fields are NUL terminated and owned by the plugin; they must
/// stay valid for the lifetime of the process.
#[repr(C)]
pub struct PluginToolVTable {
    pub id: *const c_char,
    pub name: *const c_char,
    pub description: *const c_char,
    pub icon: *const c_char,
    /// Tab id: `system`, `network`, `files`, `developer` or `more`.
    pub tab: *const c_char,
    /// Creates the tool state owned by the plugin.
    pub create: unsafe extern "C" fn() -> *mut c_void,
    /// Destroys the tool state.
    pub destroy: unsafe extern "C" fn(*mut c_void),
    /// Draws the tool UI.
    pub ui: unsafe extern "C" fn(*mut c_void, *mut egui::Ui, *const HostApi),
}

/// Description returned by `tooljar_plugin_init`.
#[repr(C)]
pub struct PluginEntry {
    pub api_version: u32,
    pub name: *const c_char,
    pub version: *const c_char,
    pub author: *const c_char,
    pub description: *const c_char,
    pub tool_count: u32,
    pub tools: *const PluginToolVTable,
}

type PluginInit = unsafe extern "C" fn() -> *const PluginEntry;

const INIT_SYMBOL: &[u8] = b"tooljar_plugin_init";

unsafe extern "C" fn host_log(level: u32, message: *const c_char) {
    if message.is_null() {
        return;
    }
    let text = CStr::from_ptr(message).to_string_lossy().to_string();
    match level {
        0 => eprintln!("[plugin] {text}"),
        1 => eprintln!("[plugin][warn] {text}"),
        _ => eprintln!("[plugin][error] {text}"),
    }
}

unsafe extern "C" fn host_open_url(url: *const c_char) {
    if url.is_null() {
        return;
    }
    let text = CStr::from_ptr(url).to_string_lossy().to_string();
    let _ = open::that_detached(text);
}

static HOST_API: HostApi = HostApi { api_version: API_VERSION, log: host_log, open_url: host_open_url };

/// Metadata about a loaded plugin, shown on the Plugins tab.
#[derive(Clone, Debug)]
pub struct PluginInfo {
    pub file_name: String,
    pub path: PathBuf,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub tool_ids: Vec<String>,
    pub enabled: bool,
}

struct PluginTool {
    vtable: &'static PluginToolVTable,
    state: *mut c_void,
    info: ToolInfo,
}

impl Tool for PluginTool {
    fn info(&self) -> ToolInfo {
        self.info
    }

    fn ui(&mut self, ui: &mut egui::Ui, _ctx: &mut crate::tool::ToolCtx) {
        unsafe { (self.vtable.ui)(self.state, ui as *mut egui::Ui, &HOST_API) }
    }
}

impl Drop for PluginTool {
    fn drop(&mut self) {
        unsafe { (self.vtable.destroy)(self.state) }
    }
}

/// Result of scanning a plugin directory.
#[derive(Default)]
pub struct PluginManager {
    pub plugins: Vec<PluginInfo>,
    pub errors: Vec<(String, String)>,
    tools: Vec<(ToolInfo, PluginTool)>,
}

impl PluginManager {
    /// Scan `dir` and load every plugin that is not disabled.
    pub fn load(dir: &Path, disabled: &[String]) -> Self {
        let mut manager = PluginManager::default();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return manager;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && has_library_extension(p))
            .collect();
        files.sort();

        for path in files {
            let file_name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if disabled.iter().any(|d| d == &file_name) {
                manager.plugins.push(PluginInfo {
                    file_name,
                    path,
                    name: "Disabled plugin".to_string(),
                    version: String::new(),
                    author: String::new(),
                    description: String::new(),
                    tool_ids: Vec::new(),
                    enabled: false,
                });
                continue;
            }
            match unsafe { load_plugin(&path) } {
                Ok((info, tools)) => {
                    let ids = tools.iter().map(|(i, _)| i.id.to_string()).collect();
                    manager.plugins.push(PluginInfo { file_name, path, tool_ids: ids, enabled: true, ..info });
                    manager.tools.extend(tools);
                }
                Err(e) => manager.errors.push((file_name, e)),
            }
        }
        manager
    }

    /// Move the loaded tools into the registry.
    pub fn install(&mut self, registry: &mut crate::registry::Registry) {
        let plugin_name = |id: &str| id.to_string();
        for (info, tool) in self.tools.drain(..) {
            let owner = self
                .plugins
                .iter()
                .find(|p| p.tool_ids.iter().any(|t| t == info.id))
                .map(|p| p.name.clone())
                .unwrap_or_else(|| plugin_name(info.id));
            registry.register_plugin_tool(info, Box::new(tool), owner);
        }
    }
}

fn has_library_extension(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let ext = ext.to_lowercase();
            ext == "dll" || ext == "so" || ext == "dylib"
        }
        None => false,
    }
}

unsafe fn cstr_from_ptr(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().to_string()
    }
}

unsafe fn load_plugin(path: &Path) -> Result<(PluginInfo, Vec<(ToolInfo, PluginTool)>), String> {
    let library = libloading::Library::new(path).map_err(|e| format!("cannot load library: {e}"))?;
    let init: libloading::Symbol<PluginInit> = library
        .get(INIT_SYMBOL)
        .map_err(|e| format!("missing symbol tooljar_plugin_init: {e}"))?;
    let entry_ptr = init();
    if entry_ptr.is_null() {
        return Err("tooljar_plugin_init returned null".to_string());
    }
    let entry = &*entry_ptr;
    if entry.api_version != API_VERSION {
        return Err(format!("plugin targets ABI {} but ToolJar implements {API_VERSION}", entry.api_version));
    }

    // Keep the library alive for the rest of the process.
    std::mem::forget(library);

    let name = cstr_from_ptr(entry.name);
    let version = cstr_from_ptr(entry.version);
    let author = cstr_from_ptr(entry.author);
    let description = cstr_from_ptr(entry.description);

    let mut tools = Vec::new();
    if entry.tool_count > 0 && !entry.tools.is_null() {
        let vtables = std::slice::from_raw_parts(entry.tools, entry.tool_count as usize);
        for vtable in vtables {
            let vtable: &'static PluginToolVTable = &*(vtable as *const PluginToolVTable);
            let id = cstr_from_ptr(vtable.id);
            let tool_name = cstr_from_ptr(vtable.name);
            let tool_description = cstr_from_ptr(vtable.description);
            let icon = cstr_from_ptr(vtable.icon);
            let tab = match cstr_from_ptr(vtable.tab).as_str() {
                "system" => Tab::System,
                "network" => Tab::Network,
                "files" => Tab::Files,
                "developer" => Tab::Developer,
                "more" => Tab::More,
                _ => Tab::More,
            };
            if id.is_empty() || tool_name.is_empty() {
                return Err("plugin tool is missing an id or a name".to_string());
            }
            let info = ToolInfo {
                id: Box::leak(id.clone().into_boxed_str()),
                name: Box::leak(tool_name.into_boxed_str()),
                description: Box::leak(tool_description.into_boxed_str()),
                icon: Box::leak(icon.into_boxed_str()),
                tab,
                keywords: &[],
            };
            let state = (vtable.create)();
            tools.push((info, PluginTool { vtable, state, info }));
        }
    }

    let info = PluginInfo {
        file_name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        path: path.to_path_buf(),
        name: if name.is_empty() { "Unnamed plugin".to_string() } else { name },
        version,
        author,
        description,
        tool_ids: Vec::new(),
        enabled: true,
    };
    Ok((info, tools))
}

/// Helper used by plugins written in Rust (see the `plugin-api` crate).
pub fn c_string(value: &str) -> CString {
    CString::new(value.replace('\0', "")).unwrap_or_default()
}
