# ToolJar - handoff notes for the next AI

This file is written for the next assistant (or human) that continues work on
ToolJar. It records what the project is, how it is built, what changed in the
last big refactor and which pitfalls to avoid.

## 1. What the project is

ToolJar is a single portable Windows executable (`tooljar.exe`) that bundles
forty-three local tools behind one egui interface. It is written in Rust.

- GUI: `eframe` / `egui` 0.29 (glow backend), `egui_extras` for SVG and images.
- System data: `sysinfo`, `windows` (Win32), `winreg`, `wmi`.
- Network tab only: `ureq` (TLS) - every other tool is fully offline.
- Icons: Lucide SVGs embedded in `src/icons_data.rs`, tinted at draw time.
- Fonts: Inter, JetBrains Mono, Vazirmatn (Persian/Arabic glyphs) embedded in
  `assets/fonts`.

Tabs: Dashboard, System, Network, Files, Developer, Gaming, More + Settings.

## 2. Repository layout

```
src/
  main.rs        entry point, elevated DNS helper mode, window options
  app.rs         shell: tab bar, sidebar, command palette, status bar, tray hooks
  tool.rs        Tab enum, Tool trait, ToolCtx, toasts, Job and Channel helpers
  registry.rs    tool registry and search (Ctrl+K palette)
  config.rs      %APPDATA%\ToolJar\config.json, author constants, gaming data
  theme.rs       palettes, fonts, egui style
  ui.rs          shared widgets (cards, buttons, progress bars, dialogs)
  icons.rs       icon registry, icons_data.rs is generated
  dns.rs         DNS profiles, adapters, benchmark, elevation
  stats.rs       one background sampler shared by dashboard/overlay/tools
  hwmon.rs       temperature sensors (WMI, LibreHardwareMonitor, ACPI)
  gaming.rs      game detection, launching, priorities, power plans, GPU
  tray.rs        notification area icon (hidden window + Shell_NotifyIcon)
  startup.rs     "Start with Windows" registry entry
  overlay.rs     floating always-on-top system overlay
  tabs/          dashboard.rs, settings.rs
  tools/         one file per tool, each with a `register()` function
```

`tools/fetch_icons.py` regenerates `src/icons_data.rs` from the Lucide set.
`docs/TOOLS.md` explains how to write a new tool.

## 3. How to build and check

```bash
cargo check --all-targets                              # host (Linux/macOS)
cargo check --target x86_64-pc-windows-msvc            # Windows types
cargo build --release                                  # on Windows
```

The Windows-only code (`#[cfg(windows)]`) is the part that most often breaks,
so always type check with a Windows target as well. On a Linux host:

```bash
rustup target add x86_64-pc-windows-gnu
sudo apt-get install gcc-mingw-w64-x86-64
cargo check --target x86_64-pc-windows-gnu
```

`cargo check` does not link, so this works without a Windows SDK. The MSVC
target needs `lib.exe` and fails on Linux; the GNU target does not.

Releases are produced by `.github/workflows/release.yml`: pushing a `v*` tag
builds `tooljar.exe` on `windows-latest` and publishes the exe, a zip and a
SHA-256 file to the GitHub release page.

When bumping the version in `Cargo.toml`, run `cargo check` once so
`Cargo.lock` is updated, otherwise `cargo build --locked` fails in CI. The
current release is `v0.2.0`.

```bash
sed -i 's/^version = ".*"/version = "0.3.0"/' Cargo.toml
cargo check --all-targets            # refreshes Cargo.lock
git add -A && git commit -m "Release 0.3.0"
git tag v0.3.0 && git push origin main && git push origin v0.3.0
gh release view v0.3.0               # check that the assets were published
```

## 4. What changed in the last refactor

1. **The plugin system was removed completely** (loader, `plugin-api` crate,
   example plugin, docs, `libloading` dependency, `PluginSettings`). Tools are
   now always compiled in and registered in `src/tools/mod.rs`.
2. **A Gaming tab was added** before More, with ten tools:
   `game_library`, `fps_monitor`, `hardware_monitor`, `game_booster`,
   `game_launcher`, `gaming_network`, `game_capture`, `gaming_profiles`,
   `game_storage`, `benchmark`.
3. **Tray and start-up**: `tray.rs` creates a hidden window on its own thread
   and adds a `Shell_NotifyIcon` entry with an "Open / Quit" menu. Closing the
   main window sends `ViewportCommand::CancelClose` and hides it instead of
   quitting when `minimize_to_tray` is on. `startup.rs` writes the current
   user's `Run` key when `run_on_startup` is enabled.
4. **Settings**: the author block (name, GitHub, bio) is compiled in as
   constants in `config.rs` and cannot be edited. The greeting uses the Windows
   account name (`util::current_user`).
5. **CPU temperature**: `hwmon.rs` now tries LibreHardwareMonitor,
   OpenHardwareMonitor, ACPI thermal zones and `Win32_TemperatureProbe`, keeps
   only plausible values (5..125 °C) and reports which sensor answered.
6. **Layout fixes** that affect every tool (see section 5).
7. **Game capture** records an MJPEG AVI video (`src/avi.rs` writes the RIFF
   container by hand, the frames are JPEG encoded with the `image` crate).
8. **Frame rate**: `src/fps.rs` opens an Event Tracing session
   (`Microsoft-Windows-DXGI`, event id 42 = `Present_Start`) and counts the
   presents of the selected process. It needs administrator rights; without
   them the tools fall back to the frame rate of the ToolJar window.
   `src/fps_overlay.rs` is the always-on-top counter that can sit in any
   screen corner.
9. **Cursor**: `theme::apply` sets `visuals.interact_cursor` to
   `PointingHand`, so every egui widget shows a hand. Hand written click
   areas (`ui.interact`, `allocate_exact_size` with `Sense::click()`) need an
   explicit `.on_hover_cursor(egui::CursorIcon::PointingHand)`.
10. **Favourites** use the gold colour from the palette, both in the sidebar
   and on the star button of the tool header.

## 5. Layout rules - read before touching UI code

These were the bugs that made the interface look broken. They are all easy to
reintroduce.

- `ui::card` / `card_response` / `card_flush` call `ui.set_min_width` so a card
  always fills the width it is given. Without it a card in a grid column
  shrinks to its content and the columns stop lining up.
- `tabs::dashboard::responsive_grid` and `ui::split_columns` zero
  `item_spacing.x` while placing columns. Otherwise the default item spacing is
  added on top of the explicit gap and every row overflows the content area by
  a few pixels.
- `responsive_grid` and `ui::split_columns` give every cell of a row the same
  width *and* the same height. The height comes from the previous frame
  (`ui::set_min_height` around the cell), which is why cards in a row line up
  even when their content differs. They also restore `item_spacing` inside
  each cell: zeroing it on the row propagates into the cards and glues the
  buttons together.
- Never call `ui::progress_bar` inside a horizontal row that has more widgets
  after it: it consumes the whole remaining width and pushes the next widget
  outside the panel, which makes the whole card (and the scroll area) grow.
  Use `ui::progress_bar_width` with an explicit width instead.
- The same applies to `ui::sparkline`, `ui::code_editor` and
  `ui::labeled_input`: they use the full available width, so they belong in
  vertical layouts or inside an explicit `allocate_ui_with_layout`.
- `ui::card` does not clip: if the content is wider than the card, the frame
  grows and the page gets a horizontal overflow. Reserve the width of trailing
  widgets (`ui.available_width() - reserved`) when laying out a row.

## 6. How the UI was verified

The app runs headless on Linux under Xvfb, which makes it possible to take
real screenshots of any tool:

```bash
Xvfb :99 -screen 0 1400x900x24 &
DISPLAY=:99 ./target/debug/tooljar --tool process-manager &
DISPLAY=:99 import -window root /tmp/shot.png
```

`--tool <id>` and `--tab <name>` select the initial view. Card rectangles can
then be measured from the PNG (the default theme paints cards with `#171c24`)
to detect overflow past the content area or overlapping cards. Use that loop
after changing layout code.

## 7. Known limitations

- **FPS of another application** cannot be read without administrator rights:
  Windows only exposes frame timing through Event Tracing. `fps_monitor`
  therefore reports ToolJar's own render loop, the display refresh rate and
  the load of the selected game process, and says so in the UI.
- **OCR** uses the Windows OCR engine. It is local, needs no API and supports
  every language pack that is installed, Persian included. A bundled model was
  not added because it would add a large dependency to a single-file build.
- Game detection covers Steam, Epic, GOG, Ubisoft and Riot. Other launchers
  can be added manually in the Game Library.
- Recording writes GIF files; there is no video encoder in the binary.

## 8. Conventions

- No emojis anywhere; icons are SVG only.
- English UI.
- Tools never block the UI thread: long work goes into `Job::spawn` and the
  result is polled every frame.
- Destructive actions ask for confirmation when
  `config.confirm_destructive` is on.
- Everything is local; only the Network tab may touch the internet.
