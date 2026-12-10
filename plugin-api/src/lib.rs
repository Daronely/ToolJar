//! Rust bindings for writing ToolJar plugins.
//!
//! A plugin is a shared library (`.dll` on Windows, `.so` on Linux) that
//! exports `tooljar_plugin_init`. Implement [`PluginTool`] for each tool and
//! declare the plugin with [`declare_plugin!`].
//!
//! ```ignore
//! use tooljar_plugin_api::{declare_plugin, HostApi, PluginTool};
//!
//! #[derive(Default)]
//! struct HelloTool;
//!
//! impl PluginTool for HelloTool {
//!     const ID: &'static str = "hello";
//!     const NAME: &'static str = "Hello";
//!     const DESCRIPTION: &'static str = "A minimal example tool";
//!     const ICON: &'static str = "sparkles";
//!     const TAB: &'static str = "more";
//!
//!     fn ui(&mut self, ui: &mut egui::Ui, _host: &HostApi) {
//!         ui.label("Hello from a plugin");
//!     }
//! }
//!
//! declare_plugin! {
//!     name: "Hello plugin",
//!     version: "0.1.0",
//!     author: "You",
//!     description: "Example plugin",
//!     tools: [HelloTool]
//! }
//! ```

use std::ffi::{c_char, c_void, CString};

/// ABI version. ToolJar refuses plugins built against another version.
pub const API_VERSION: u32 = 1;

/// Services the host offers to plugins.
#[repr(C)]
pub struct HostApi {
    pub api_version: u32,
    /// 0 = info, 1 = warning, 2 = error.
    pub log: unsafe extern "C" fn(level: u32, message: *const c_char),
    /// Opens a URL or a file with the system default handler.
    pub open_url: unsafe extern "C" fn(url: *const c_char),
}

impl HostApi {
    /// Write a message to the ToolJar log.
    pub fn log(&self, level: u32, message: &str) {
        if let Ok(text) = CString::new(message) {
            unsafe { (self.log)(level, text.as_ptr()) }
        }
    }

    /// Open a URL in the default browser.
    pub fn open(&self, url: &str) {
        if let Ok(text) = CString::new(url) {
            unsafe { (self.open_url)(text.as_ptr()) }
        }
    }
}

/// Table describing one tool. Strings are NUL terminated and must stay valid
/// for the lifetime of the process.
#[repr(C)]
pub struct PluginToolVTable {
    pub id: *const c_char,
    pub name: *const c_char,
    pub description: *const c_char,
    pub icon: *const c_char,
    pub tab: *const c_char,
    pub create: unsafe extern "C" fn() -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void),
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

/// Implement this trait for every tool the plugin provides.
pub trait PluginTool: Default + 'static {
    const ID: &'static str;
    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    const ICON: &'static str;
    /// `system`, `network`, `files`, `developer` or `more`.
    const TAB: &'static str = "more";

    fn ui(&mut self, ui: &mut egui::Ui, host: &HostApi);
}

/// Metadata used by [`declare_plugin!`].
pub struct PluginDefinition {
    pub name: &'static str,
    pub version: &'static str,
    pub author: &'static str,
    pub description: &'static str,
    pub tools: Vec<PluginToolVTable>,
}

fn leak_cstring(value: &str) -> *const c_char {
    let text = CString::new(value.replace('\0', "")).unwrap_or_default();
    Box::leak(text.into_boxed_c_str()).as_ptr()
}

/// Build a vtable for a tool type.
pub fn vtable<T: PluginTool>() -> PluginToolVTable {
    unsafe extern "C" fn create<T: PluginTool>() -> *mut c_void {
        Box::into_raw(Box::new(T::default())) as *mut c_void
    }

    unsafe extern "C" fn destroy<T: PluginTool>(state: *mut c_void) {
        if !state.is_null() {
            drop(Box::from_raw(state as *mut T));
        }
    }

    unsafe extern "C" fn draw<T: PluginTool>(state: *mut c_void, ui: *mut egui::Ui, host: *const HostApi) {
        if state.is_null() || ui.is_null() || host.is_null() {
            return;
        }
        let tool = &mut *(state as *mut T);
        tool.ui(&mut *ui, &*host);
    }

    PluginToolVTable {
        id: leak_cstring(T::ID),
        name: leak_cstring(T::NAME),
        description: leak_cstring(T::DESCRIPTION),
        icon: leak_cstring(T::ICON),
        tab: leak_cstring(T::TAB),
        create: create::<T>,
        destroy: destroy::<T>,
        ui: draw::<T>,
    }
}

/// Allocate the entry point structure. Called by [`declare_plugin!`].
pub fn build_entry(definition: PluginDefinition) -> *const PluginEntry {
    let tools = Box::leak(definition.tools.into_boxed_slice());
    let entry = Box::leak(Box::new(PluginEntry {
        api_version: API_VERSION,
        name: leak_cstring(definition.name),
        version: leak_cstring(definition.version),
        author: leak_cstring(definition.author),
        description: leak_cstring(definition.description),
        tool_count: tools.len() as u32,
        tools: tools.as_ptr(),
    }));
    entry
}

/// Export the plugin entry point.
#[macro_export]
macro_rules! declare_plugin {
    (
        name: $name:expr,
        version: $version:expr,
        author: $author:expr,
        description: $description:expr,
        tools: [$($tool:ty),*]
    ) => {
        #[no_mangle]
        pub extern "C" fn tooljar_plugin_init() -> *const $crate::PluginEntry {
            let tools = vec![$($crate::vtable::<$tool>()),*];
            $crate::build_entry($crate::PluginDefinition {
                name: $name,
                version: $version,
                author: $author,
                description: $description,
                tools,
            })
        }
    };
}
