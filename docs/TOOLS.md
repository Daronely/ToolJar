# Writing a ToolJar tool

Every tool is a single file in `src/tools/` that implements the `Tool` trait.
Tools are independent modules: they own their state, draw their own UI and
never touch the shell code.

## The trait

```rust
use egui::Ui;
use crate::registry::Registry;
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};

pub struct MyTool {
    // state
}

impl Tool for MyTool {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("my-tool", "My Tool", "One line description", "icon-name", Tab::System)
            .with_keywords(&["search", "terms"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        // draw
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(MyTool::default()));
}
```

* `ToolInfo::new(id, name, description, icon, tab)` - ids are kebab-case and
  must stay stable, they are stored in the config file.
* The shell already draws the page header (icon, title, description, favourite
  and pin buttons). **Do not draw your own title.**
* `ui` fills the content area below the header. Wrap long content in
  `ui::scroll_area(ui, "unique_id", |ui| { ... })` and always adapt to
  `ui.available_width()`; the window can be resized freely.

## ToolCtx

```rust
ctx.egui        // &egui::Context - clone it into background threads
ctx.stats       // &StatsHandle - shared CPU/memory/disk/net/temperature sampler
ctx.toasts      // &mut Toasts - info / success / warning / error notifications
ctx.config      // &mut AppConfig - persistent settings (do not add fields)
ctx.nav         // &mut Nav - nav.open_tool = Some("id".into()) opens another tool
```

## Background work

Never block the UI thread. Use `Job` for a single result and `Channel` for a
stream of values, then poll inside `ui()`:

```rust
if !self.job.is_running() && ui.button("Run").clicked() {
    let ctx = ctx.egui.clone();
    self.job = Job::spawn(&ctx, move || do_work());
}
if let Some(result) = self.job.poll() { self.result = Some(result); }

let (tx, channel) = Channel::new();
std::thread::spawn(move || { let _ = tx.send(value); });
for value in self.channel.drain() { self.rows.push(value); }
```

`Job::spawn` requests a repaint when the value arrives. A `Channel` does not,
so a worker that streams values must clone `ctx.egui` and call
`request_repaint()` itself. Keep threads short lived and use
`std::sync::atomic::AtomicBool` to cancel long scans.

## Shared helpers

| Module | What it gives you |
| --- | --- |
| `crate::ui` | `card`, `card_response`, `card_flush`, `section_label`, `card_title`, `primary_button`, `secondary_button`, `danger_button`, `icon_button`, `badge`, `kv_row`, `kv_row_mono`, `progress_bar`, `sparkline`, `switch`, `switch_row`, `search_field`, `empty_state`, `scroll_area`, `copy_text`, `copy_button`, `code_editor`, `soft_separator`, `Confirm` |
| `crate::icons` | `show(ui, "name", size, color)`, `paint_at(ui, rect, "name", color)`, `names()` |
| `crate::theme` | `palette()` (colours), `font(size, "medium" \| "semibold" \| "bold")`, `mono(size)`, `mix(a, b, t)`, `rounding(radius)` |
| `crate::util` | `format_bytes`, `format_rate`, `format_duration`, `truncate_middle`, `file_name`, `extension`, `percent` |
| `crate::stats` | `StatsHandle::read(\|snap\| ...)`, `Snapshot` fields |
| `crate::net` | `resolve`, `tcp_connect`, `tcp_latency`, `port_open`, `best_latency_ms`, `http_agent` |
| `crate::icmp` | `ping(ip, ttl, timeout_ms)`, `resolve_v4(host)` |
| `crate::dns` | `adapters`, `current_servers`, `flush`, `benchmark`, `probe`, `apply_servers`, `reset_to_automatic` |
| `crate::hwmon` | `cpu_temperature`, `wmi_query::<T>(namespace, wql)`, `cimv2_query::<T>(wql)` (Windows only) |

Icon names are the Lucide names in `src/icons_data.rs` (for example `cpu`,
`trash`, `refresh-cw`, `download`, `copy`, `search`, `check`, `x`). Check the
file before using a name; unknown names fall back to a dot.

## Palette

`let p = crate::theme::palette();` gives `bg, panel, card, card_hover, input,
border, text, muted, faint, accent, on_accent, success, warning, danger,
is_dark` plus soft variants such as `p.accent_soft()`.

## House rules

* English UI text only, **no emoji anywhere**. Icons are always SVG through
  `crate::icons`.
* Everything is local and offline, except the tools on the Network tab.
* Do not add dependencies and do not edit files outside your own tool modules.
  If you need a helper, define it in your file. If the shell needs a change,
  describe it in your final message instead.
* Windows APIs live behind `#[cfg(windows)]` with a small non-Windows fallback
  so the crate keeps compiling on Linux.
* Never `unwrap()` on user data, never panic. Show errors inline with
  `p.danger` and a toast.
* Destructive actions use `ui::Confirm` (and respect
  `ctx.config.confirm_destructive`).
* Long running work shows progress, not a frozen window.
* Tables use `egui::Grid` or manual rows with fixed column widths so they stay
  readable on small windows.

## Verified API notes (the versions in Cargo.toml)

**egui 0.29**

* `Rounding` (not `CornerRadius`); use `crate::theme::rounding(px)`.
* `painter.rect_stroke(rect, rounding, stroke)` takes three arguments.
* `Margin::same(f32)`, `Rounding::same(f32)`.
* `ui.allocate_space(size)` returns `(Id, Rect)`; `ui.allocate_exact_size`
  returns `(Rect, Response)`.
* `ScrollArea::id_salt` and `ComboBox::from_id_salt` (the `*_source` names are
  deprecated).
* `Visuals` widget styles live in `visuals.widgets.{noninteractive, inactive,
  hovered, active, open}`.
* `egui::lerp(range, t)` takes a range, e.g. `lerp(0.0..=1.0, t)`.
* `Response::interact(sense)`, `Response::on_hover_text`, `Response::changed()`.
* Text: `egui::RichText::new(..).font(FontId).color(..)`, `ui.label(..)`.

**sysinfo 0.32**

* `System::new_all()`, `sys.refresh_cpu_usage()`, `sys.refresh_memory()`,
  `sys.refresh_processes(ProcessesToUpdate::All, false)`,
  `sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::everything())`.
* `sys.processes()` is a `HashMap<Pid, Process>`.
* `Process`: `pid()`, `name() -> &OsStr` (use `to_string_lossy()`), `exe() ->
  Option<&Path>`, `cmd() -> &[OsString]`, `cwd()`, `cpu_usage() -> f32`,
  `memory() -> u64`, `virtual_memory()`, `disk_usage() -> DiskUsage`
  (`read_bytes`, `written_bytes`, `total_read_bytes`, `total_written_bytes`),
  `start_time()`, `run_time()`, `status()`, `parent() -> Option<Pid>`,
  `kill()`, `kill_with(Signal)`. `tasks()` is `None` on Windows, so thread
  counts have to come from the ToolHelp API.
* `System::uptime()`, `System::host_name()`, `System::long_os_version()`,
  `System::name()` are associated functions.
* Disks, networks and components are separate structs: `Disks`, `Networks`,
  `Components`, each with `new_with_refreshed_list()` and `refresh()`.

**windows 0.58** (`windows::Win32::...`)

* Everything is `unsafe`; results are `windows::core::Result<T>` and handles
  are closed with `CloseHandle`.
* `IsUserAnAdmin() -> BOOL`, `ShellExecuteExW(&mut SHELLEXECUTEINFOW)`.
* ICMP: `IcmpCreateFile`, `IcmpSendEcho`, `IcmpCloseHandle` (see
  `src/icmp.rs` for a working example).
* WinRT (`windows::Media::Ocr`, `windows::Graphics::Imaging`) uses
  `IAsyncOperation<T>`; block on it with `.get()`.

**winreg 0.52**

```rust
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};
use winreg::RegKey;
let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
let key = hklm.open_subkey_with_flags("SOFTWARE\\...", KEY_READ)?;
let value: String = key.get_value("Name").unwrap_or_default();
for name in key.enum_keys().flatten() { /* sub key names */ }
```

## Checking your work

```bash
tools/check.sh            # runs cargo check for the Windows target, serialised with a lock
```

The script prints only errors. Fix everything it reports before you finish.
