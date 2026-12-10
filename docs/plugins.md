# Writing ToolJar plugins

ToolJar loads native plugins from the `plugins` folder next to the
executable. A plugin is a shared library (`.dll` on Windows, `.so` on Linux,
`.dylib` on macOS) that exports one symbol:

```c
const PluginEntry* tooljar_plugin_init(void);
```

Plugins are loaded once at start-up and are never unloaded, so the strings and
vtables they return stay valid for the lifetime of the process. ToolJar refuses
a plugin whose `api_version` does not match the version it implements.

## Using the Rust bindings

Add the crate from this repository as a dependency:

```toml
[dependencies]
tooljar-plugin-api = { path = "../../plugin-api" }
egui = "=0.29.1"

[lib]
crate-type = ["cdylib"]
```

Implement `PluginTool` for every tool and declare the plugin:

```rust
use tooljar_plugin_api::{declare_plugin, HostApi, PluginTool};

#[derive(Default)]
struct WordCount {
    text: String,
}

impl PluginTool for WordCount {
    const ID: &'static str = "word-count";
    const NAME: &'static str = "Word Count";
    const DESCRIPTION: &'static str = "Counts words and characters";
    const ICON: &'static str = "type";
    const TAB: &'static str = "developer";

    fn ui(&mut self, ui: &mut egui::Ui, host: &HostApi) {
        ui.text_edit_multiline(&mut self.text);
        ui.label(format!("{} words", self.text.split_whitespace().count()));
        if ui.button("Open docs").clicked() {
            host.open("https://github.com/Daronely/ToolJar");
        }
    }
}

declare_plugin! {
    name: "Word Count",
    version: "0.1.0",
    author: "Your name",
    description: "Adds a word counter to the Developer tab",
    tools: [WordCount]
}
```

Build it and copy the library into the plugin folder:

```bash
cargo build --release
# Windows
copy target\release\hello_plugin.dll <ToolJar folder>\plugins\
# Linux
cp target/release/libhello_plugin.so <ToolJar folder>/plugins/
```

Restart ToolJar. The tools appear on the tab given by `TAB`
(`system`, `network`, `files`, `developer` or `more`), are searchable with
Ctrl+K and can be pinned to the dashboard like built-in tools.

`ICON` is the name of a Lucide icon, for example `cpu`, `type`, `package` or
`sparkles`. Unknown names fall back to a dot.

## The raw ABI

If you prefer another language, the structures are plain C:

```c
typedef struct HostApi {
    uint32_t api_version;
    void (*log)(uint32_t level, const char* message);
    void (*open_url)(const char* url);
} HostApi;

typedef struct PluginToolVTable {
    const char* id;
    const char* name;
    const char* description;
    const char* icon;
    const char* tab;
    void* (*create)(void);
    void (*destroy)(void* state);
    void (*ui)(void* state, void* egui_ui, const HostApi* host);
} PluginToolVTable;

typedef struct PluginEntry {
    uint32_t api_version;      // must be 1
    const char* name;
    const char* version;
    const char* author;
    const char* description;
    uint32_t tool_count;
    const PluginToolVTable* tools;
} PluginEntry;
```

The `ui` callback receives a raw `egui::Ui*`. Plugins must be built against
the same egui version as ToolJar (0.29) and must never unwind across the FFI
boundary.

## Reference plugin

`examples/hello-plugin` in this repository is a complete, minimal plugin. The
Plugins tab in the app lists every loaded plugin, shows load errors and has a
button to open the plugin folder.
