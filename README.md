<h1 align="center">ToolJar</h1>

<p align="center">43 Windows utilities in one portable Rust application.<br />Search with <kbd>Ctrl</kbd> + <kbd>K</kbd>, pin frequent tools and keep an eye on system activity.</p>

<p align="center"><a href="https://github.com/Daronely/ToolJar/releases/latest">Windows release</a> &nbsp; · &nbsp; <a href="#building-from-source">Build from source</a> &nbsp; · &nbsp; <a href="docs/TOOLS.md">Add a tool</a> &nbsp; · &nbsp; <a href="LICENSE">MIT</a></p>

<p align="center"><a href="docs/images/json-formatter.png"><img src="docs/images/json-formatter.png" width="100%" alt="ToolJar formatting its built-in JSON sample side by side" /></a></p>

<p align="center"><sub>Developer → JSON Formatter · Sample input and formatted output from a local Linux build. The packaged release targets Windows.</sub></p>

## Try the formatter

Download the executable from the [release page](https://github.com/Daronely/ToolJar/releases) and compare its SHA-256 with the published checksum. Open **Developer → JSON Formatter**, choose **Sample** and click **Format**. Switch to **Tree** to inspect nested values.

| If you need to… | Start here |
| --- | --- |
| Compare files before moving a folder | Files → File Hash or Duplicate Finder |
| Convert data for a report | Developer → JSON Formatter or SQL Formatter |
| Watch CPU and memory while another app runs | Dashboard → system overlay |

<details>
<summary><b>View the dashboard and quick access area</b></summary>

![ToolJar dashboard with resource charts and pinned actions](docs/images/dashboard.png)

System readings depend on the host. This local build shows unavailable sensors as `n/a`.

</details>

## Highlights

- **Dashboard** - live CPU, memory, disk, network and temperature tiles, a
  customisable quick access area and a one-click DNS switch.
- **System** - a process manager that goes beyond Task Manager (tree view,
  affinity, priorities, suspend/resume, per-process TCP connections), startup
  and service managers, detailed battery health, hardware inventory and a
  Windows cleanup tool that shows exactly what it deletes.
- **Network** - ping, traceroute, DNS lookup, IP lookup, port checker, Wi-Fi
  analyser, speed test and a full DNS changer with saved profiles, latency
  benchmark, DHCP reset and cache flush.
- **Files** - file converter, batch rename with undo, duplicate finder, OCR
  (Windows OCR engine with every installed language, Persian and Arabic
  included), archive manager, file hashes and a disk analyser that shows the
  heaviest files and folders.
- **Developer** - JSON formatter with a tree view, JWT decoder, regex tester,
  API client, SQL formatter and encoding tools.
- **Gaming** - game library and launcher, FPS and frame time monitor, hardware
  monitor, game booster, gaming network monitor, screenshot and gameplay
  recording, per game profiles, storage manager and a system benchmark.
- **More** - QR generator (SVG and PNG), password and passphrase generator,
  clipboard manager, screen colour picker, screenshot tool and unit converter.
- **Ctrl + K** - search every tool from anywhere, **favourites** and a
  **dashboard pin** for the tools you use most.
- Five themes, a custom accent colour, UI scaling and a floating always-on-top
  system overlay.
- A notification area icon: closing the window keeps ToolJar in the tray, and
  **Settings > Behaviour** can start ToolJar with Windows.

## Windows release

The portable executable is unsigned. Use the [release assets](https://github.com/Daronely/ToolJar/releases) and published checksums to verify your download. The [release workflow](.github/workflows/release.yml) documents the build.

## Building from source

Requirements: Rust (stable) and, when cross compiling from Linux, the
`x86_64-pc-windows-gnu` target plus mingw-w64.

```bash
cargo build --release --target x86_64-pc-windows-gnu
# -> target/x86_64-pc-windows-gnu/release/tooljar.exe
```

On Windows the plain `cargo build --release` is enough.

## Using the tools

- The tab bar adapts to the window width, and every tool is laid out to work
  from a 640 px window up to a 4K monitor. **Settings > Appearance** has a UI
  scale slider if you want everything larger.
- **Ctrl + K** opens the command palette; type part of a tool name and press
  Enter.
- The star in a tool header adds it to favourites, the pin adds it to the
  dashboard quick access area (**Customize** on the dashboard edits the list).
- Changing DNS, killing protected processes, stopping services and some
  cleanup categories need administrator rights. ToolJar runs as a normal user
  and asks Windows for elevation only for the few seconds a privileged action
  needs.
- Settings, favourites, DNS profiles and clipboard history live in
  `%APPDATA%\ToolJar\config.json`.

## Project layout

```
src/
  main.rs        entry point, elevated DNS helper mode
  app.rs         shell: tab bar, sidebar, command palette, status bar
  tool.rs        Tool trait, ToolCtx, toasts, Job and Channel helpers
  registry.rs    tool registry and search
  theme.rs       palettes, fonts, egui style
  ui.rs          shared widgets (cards, buttons, charts, dialogs)
  icons.rs       SVG icon registry
  dns.rs         DNS engine (profiles, adapters, benchmark, elevation)
  stats.rs       background system sampler shared by the dashboard and overlay
  tabs/          dashboard and settings
  tools/         one file per tool
  gaming.rs      game detection, launching, process tuning, power plans, GPU
  tray.rs        notification area icon
  startup.rs     start with Windows entry
  hwmon.rs       temperature sensors
docs/            contributor guide
```

`docs/TOOLS.md` explains how to write a tool.

## Security and antivirus

ToolJar is a normal desktop application: it does not install drivers, does not
inject code into other processes, does not pack or obfuscate its binary and
never writes to the registry unless you ask for it (the DNS servers or the
start-up entry). It reads system information through documented Windows APIs,
keeps one tray icon and optionally registers itself in the current user's
`Run` key when you enable "Start with Windows".

## Credits

- UI: [egui](https://github.com/emilk/egui) and eframe.
- Icons: [Lucide](https://lucide.dev) (ISC licence).
- Fonts: Inter (OFL), JetBrains Mono (OFL), Vazirmatn (OFL) - licences are in
  `assets/fonts`.
- Libraries: sysinfo, windows-rs, winreg, wmi, ureq, image, zip, tar, blake3,
  sha2, regex, sqlformat, qrcode, arboard, rfd and the rest of the crates.io
  ecosystem.

## Licence

MIT - see [LICENSE](LICENSE).
