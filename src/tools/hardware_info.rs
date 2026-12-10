//! Hardware Info tool.
//!
//! Collects a full hardware inventory: processor, memory (including the
//! physical slots), graphics adapters, physical disks and volumes,
//! motherboard, BIOS and the operating system. WMI provides the details that
//! the cross platform backend cannot see; every query is optional so a missing
//! class only removes a card instead of breaking the page.

use egui::{RichText, Ui};
use std::fmt::Write as _;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{format_bytes, format_duration};

#[derive(Clone, Default)]
struct Card {
    icon: &'static str,
    title: String,
    rows: Vec<(String, String)>,
}

#[derive(Clone, Default)]
struct Report {
    cards: Vec<Card>,
    errors: Vec<String>,
}

impl Report {
    fn card(&mut self, icon: &'static str, title: impl Into<String>) -> &mut Card {
        self.cards.push(Card { icon, title: title.into(), rows: Vec::new() });
        let index = self.cards.len() - 1;
        &mut self.cards[index]
    }

    fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("ToolJar hardware report\n");
        out.push_str("=======================\n\n");
        for card in &self.cards {
            let _ = writeln!(out, "[{}]", card.title);
            for (key, value) in &card.rows {
                let _ = writeln!(out, "  {key}: {value}");
            }
            out.push('\n');
        }
        if !self.errors.is_empty() {
            out.push_str("Notes\n-----\n");
            for error in &self.errors {
                let _ = writeln!(out, "  {error}");
            }
        }
        out
    }
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiProcessor {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Manufacturer")]
    manufacturer: Option<String>,
    #[serde(rename = "Caption")]
    caption: Option<String>,
    #[serde(rename = "NumberOfCores")]
    cores: Option<u32>,
    #[serde(rename = "NumberOfLogicalProcessors")]
    logical: Option<u32>,
    #[serde(rename = "MaxClockSpeed")]
    max_clock: Option<u32>,
    #[serde(rename = "L2CacheSize")]
    l2_cache: Option<u32>,
    #[serde(rename = "L3CacheSize")]
    l3_cache: Option<u32>,
    #[serde(rename = "ProcessorId")]
    processor_id: Option<String>,
    #[serde(rename = "Architecture")]
    architecture: Option<u16>,
    #[serde(rename = "VirtualizationFirmwareEnabled")]
    virtualization: Option<bool>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiMemory {
    #[serde(rename = "Capacity")]
    capacity: Option<u64>,
    #[serde(rename = "Speed")]
    speed: Option<u32>,
    #[serde(rename = "ConfiguredClockSpeed")]
    configured_speed: Option<u32>,
    #[serde(rename = "Manufacturer")]
    manufacturer: Option<String>,
    #[serde(rename = "PartNumber")]
    part_number: Option<String>,
    #[serde(rename = "SerialNumber")]
    serial_number: Option<String>,
    #[serde(rename = "BankLabel")]
    bank_label: Option<String>,
    #[serde(rename = "DeviceLocator")]
    device_locator: Option<String>,
    #[serde(rename = "FormFactor")]
    form_factor: Option<u16>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiVideo {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "AdapterCompatibility")]
    compatibility: Option<String>,
    #[serde(rename = "AdapterRAM")]
    adapter_ram: Option<u32>,
    #[serde(rename = "DriverVersion")]
    driver_version: Option<String>,
    #[serde(rename = "DriverDate")]
    driver_date: Option<String>,
    #[serde(rename = "VideoProcessor")]
    video_processor: Option<String>,
    #[serde(rename = "VideoModeDescription")]
    video_mode: Option<String>,
    #[serde(rename = "Status")]
    status: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiDisk {
    #[serde(rename = "Model")]
    model: Option<String>,
    #[serde(rename = "DeviceID")]
    device_id: Option<String>,
    #[serde(rename = "InterfaceType")]
    interface_type: Option<String>,
    #[serde(rename = "MediaType")]
    media_type: Option<String>,
    #[serde(rename = "Size")]
    size: Option<u64>,
    #[serde(rename = "SerialNumber")]
    serial_number: Option<String>,
    #[serde(rename = "FirmwareRevision")]
    firmware: Option<String>,
    #[serde(rename = "Partitions")]
    partitions: Option<u32>,
    #[serde(rename = "Status")]
    status: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiBaseBoard {
    #[serde(rename = "Manufacturer")]
    manufacturer: Option<String>,
    #[serde(rename = "Product")]
    product: Option<String>,
    #[serde(rename = "Version")]
    version: Option<String>,
    #[serde(rename = "SerialNumber")]
    serial_number: Option<String>,
    #[serde(rename = "Tag")]
    tag: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiBios {
    #[serde(rename = "Manufacturer")]
    manufacturer: Option<String>,
    #[serde(rename = "SMBIOSBIOSVersion")]
    smbios_version: Option<String>,
    #[serde(rename = "Version")]
    version: Option<String>,
    #[serde(rename = "ReleaseDate")]
    release_date: Option<String>,
    #[serde(rename = "SerialNumber")]
    serial_number: Option<String>,
    #[serde(rename = "Caption")]
    caption: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiComputerSystem {
    #[serde(rename = "Manufacturer")]
    manufacturer: Option<String>,
    #[serde(rename = "Model")]
    model: Option<String>,
    #[serde(rename = "SystemFamily")]
    family: Option<String>,
    #[serde(rename = "TotalPhysicalMemory")]
    total_memory: Option<u64>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiOperatingSystem {
    #[serde(rename = "Caption")]
    caption: Option<String>,
    #[serde(rename = "Version")]
    version: Option<String>,
    #[serde(rename = "BuildNumber")]
    build_number: Option<String>,
    #[serde(rename = "InstallDate")]
    install_date: Option<String>,
    #[serde(rename = "LastBootUpTime")]
    last_boot: Option<String>,
    #[serde(rename = "OSArchitecture")]
    architecture: Option<String>,
}

pub struct HardwareInfo {
    job: Job<Report>,
    report: Report,
    loaded: bool,
    message: Option<String>,
}

impl Default for HardwareInfo {
    fn default() -> Self {
        Self { job: Job::default(), report: Report::default(), loaded: false, message: None }
    }
}

impl Tool for HardwareInfo {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "hardware-info",
            "Hardware Info",
            "CPU, memory, GPU, storage and motherboard details",
            "microchip",
            Tab::System,
        )
        .with_keywords(&["specs", "system info", "gpu", "ram", "motherboard"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if !self.loaded {
            self.loaded = true;
            self.job = Job::spawn(ctx.egui, collect);
        }
        if let Some(report) = self.job.poll() {
            self.report = report;
        }

        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui::secondary_button(ui, "Refresh").clicked() && !self.job.is_running() {
                    self.job = Job::spawn(ctx.egui, collect);
                }
                if ui::secondary_button(ui, "Copy report").clicked() {
                    ui::copy_text(ui, self.report.to_text());
                    self.message = Some("Report copied to the clipboard".to_string());
                }
                if ui::secondary_button(ui, "Export as text").clicked() {
                    match save_report(&self.report.to_text()) {
                        Ok(Some(path)) => self.message = Some(format!("Saved to {}", path.to_string_lossy())),
                        Ok(None) => {}
                        Err(e) => {
                            self.message = Some(e.clone());
                            ctx.toasts.error(e);
                        }
                    }
                }
                if self.job.is_running() {
                    ui.label(RichText::new("Collecting...").color(p.muted));
                }
            });
            if let Some(message) = &self.message {
                ui.add_space(4.0);
                ui.label(RichText::new(message).font(theme::font(12.0, "medium")).color(p.muted));
            }
        });
        ui.add_space(8.0);

        if self.report.cards.is_empty() {
            if self.job.is_running() {
                ui::card(ui, |ui| {
                    ui.label(RichText::new("Collecting hardware information...").color(p.muted));
                });
            } else {
                ui::card(ui, |ui| {
                    ui::empty_state(
                        ui,
                        "microchip",
                        "No hardware information",
                        "Nothing could be read on this platform.",
                    );
                });
            }
            return;
        }

        let width = ui.available_width();
        let columns: usize = if width >= 900.0 { 2 } else { 1 };

        ui::scroll_area(ui, "hardware-cards", |ui| {
            if columns == 1 {
                for card in &self.report.cards {
                    draw_card(ui, card);
                    ui.add_space(10.0);
                }
            } else {
                let card_width = (width - 30.0) / 2.0;
                let mut index = 0usize;
                while index < self.report.cards.len() {
                    ui.horizontal_top(|ui| {
                        for offset in 0..columns {
                            if let Some(card) = self.report.cards.get(index + offset) {
                                ui.vertical(|ui| {
                                    ui.set_width(card_width);
                                    draw_card(ui, card);
                                });
                            }
                            if offset + 1 < columns {
                                ui.add_space(10.0);
                            }
                        }
                    });
                    ui.add_space(10.0);
                    index += columns;
                }
            }

            if !self.report.errors.is_empty() {
                ui::card(ui, |ui| {
                    ui::card_title(ui, "Notes");
                    for error in &self.report.errors {
                        ui.label(RichText::new(error).font(theme::font(12.0, "medium")).color(p.muted));
                    }
                });
            }
        });
    }
}

fn draw_card(ui: &mut Ui, card: &Card) {
    let p = palette();
    ui::card(ui, |ui| {
        ui.horizontal(|ui| {
            crate::icons::show(ui, card.icon, 16.0, p.accent);
            ui.add_space(4.0);
            ui.label(RichText::new(&card.title).font(theme::font(14.0, "semibold")).color(p.text));
        });
        ui.add_space(6.0);
        for (key, value) in &card.rows {
            ui::kv_row(ui, key, value);
        }
    });
}

fn save_report(text: &str) -> Result<Option<std::path::PathBuf>, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Text file", &["txt"])
        .set_file_name("hardware-report.txt")
        .save_file()
    else {
        return Ok(None);
    };
    std::fs::write(&path, text).map_err(|e| format!("Could not save the report: {e}"))?;
    Ok(Some(path))
}

fn text_or_dash(value: Option<String>) -> String {
    match value {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => "-".to_string(),
    }
}

fn optional<T: std::fmt::Display>(value: Option<T>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "-".to_string(),
    }
}

fn architecture_name(value: u16) -> &'static str {
    match value {
        0 => "x86",
        1 => "MIPS",
        2 => "Alpha",
        3 => "PowerPC",
        5 => "ARM",
        6 => "Itanium",
        9 => "AMD64",
        12 => "ARM64",
        _ => "Unknown",
    }
}

fn form_factor_name(value: u16) -> &'static str {
    match value {
        0 => "Unknown",
        1 => "Other",
        2 => "SIP",
        3 => "DIP",
        4 => "ZIP",
        5 => "SOJ",
        6 => "Proprietary",
        7 => "SIMM",
        8 => "DIMM",
        9 => "TSOP",
        10 => "PGA",
        11 => "RIMM",
        12 => "SODIMM",
        13 => "SRIMM",
        14 => "SMD",
        15 => "SSMP",
        16 => "QFP",
        17 => "TQFP",
        18 => "SOIC",
        19 => "LCC",
        20 => "PLCC",
        21 => "BGA",
        22 => "FPBGA",
        23 => "LGA",
        _ => "Unknown",
    }
}

// -------------------------------------------------------------- collection

fn collect() -> Report {
    let mut report = Report::default();
    let sys = sysinfo::System::new_all();

    cpu_card(&mut report, &sys);
    memory_cards(&mut report, &sys);
    gpu_cards(&mut report);
    storage_cards(&mut report);
    board_card(&mut report);
    bios_card(&mut report);
    os_card(&mut report, &sys);

    report
}

fn cpu_card(report: &mut Report, sys: &sysinfo::System) {
    let cpu = sys.cpus().first();
    let card = report.card("cpu", "Processor");
    card.rows.push((
        "Name".to_string(),
        cpu.map(|c| c.brand().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| "-".to_string()),
    ));
    card.rows.push((
        "Vendor".to_string(),
        cpu.map(|c| c.vendor_id().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| "-".to_string()),
    ));
    card.rows.push((
        "Logical processors".to_string(),
        sys.cpus().len().to_string(),
    ));
    card.rows.push((
        "Physical cores".to_string(),
        sys.physical_core_count().map(|v| v.to_string()).unwrap_or_else(|| "-".to_string()),
    ));
    let frequency = cpu.map(|c| c.frequency()).unwrap_or(0);
    card.rows.push((
        "Frequency".to_string(),
        if frequency > 0 {
            format!("{:.2} GHz", frequency as f64 / 1000.0)
        } else {
            "-".to_string()
        },
    ));

    match crate::hwmon::cimv2_query::<WmiProcessor>(
        "SELECT Name, Manufacturer, Caption, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed, L2CacheSize, L3CacheSize, ProcessorId, Architecture, VirtualizationFirmwareEnabled FROM Win32_Processor",
    ) {
        Ok(rows) => {
            if let Some(row) = rows.first() {
                if let Some(value) = row.cores {
                    card.rows.push(("Cores (WMI)".to_string(), value.to_string()));
                }
                if let Some(value) = row.logical {
                    card.rows.push(("Threads (WMI)".to_string(), value.to_string()));
                }
                if let Some(value) = row.max_clock {
                    card.rows.push(("Max clock speed".to_string(), format!("{:.2} GHz", value as f64 / 1000.0)));
                }
                if let Some(value) = row.l2_cache {
                    card.rows.push(("L2 cache".to_string(), format!("{value} KB")));
                }
                if let Some(value) = row.l3_cache {
                    card.rows.push(("L3 cache".to_string(), format!("{value} KB")));
                }
                if let Some(value) = row.architecture {
                    card.rows.push(("Architecture".to_string(), architecture_name(value).to_string()));
                }
                if let Some(value) = row.virtualization {
                    card.rows.push(("Virtualisation".to_string(), if value { "Enabled" } else { "Disabled" }.to_string()));
                }
                card.rows.push(("Identifier".to_string(), text_or_dash(row.processor_id.clone())));
                card.rows.push(("Caption".to_string(), text_or_dash(row.caption.clone())));
                card.rows.push(("Manufacturer".to_string(), text_or_dash(row.manufacturer.clone())));
                if let Some(name) = row.name.clone() {
                    if !name.trim().is_empty() && cpu.map(|c| c.brand() != name).unwrap_or(true) {
                        card.rows.push(("WMI name".to_string(), name));
                    }
                }
            }
        }
        Err(e) => report.errors.push(format!("Win32_Processor: {e}")),
    }
}

fn memory_cards(report: &mut Report, sys: &sysinfo::System) {
    let card = report.card("memory-stick", "Memory");
    card.rows.push(("Total".to_string(), format_bytes(sys.total_memory())));
    card.rows.push(("Used".to_string(), format_bytes(sys.used_memory())));
    card.rows.push((
        "Free".to_string(),
        format_bytes(sys.total_memory().saturating_sub(sys.used_memory())),
    ));
    card.rows.push(("Swap".to_string(), format_bytes(sys.total_swap())));

    match crate::hwmon::cimv2_query::<WmiMemory>(
        "SELECT Capacity, Speed, ConfiguredClockSpeed, Manufacturer, PartNumber, SerialNumber, BankLabel, DeviceLocator, FormFactor FROM Win32_PhysicalMemory",
    ) {
        Ok(rows) => {
            for (index, row) in rows.iter().enumerate() {
                let slot = report.card("memory-stick", format!("Memory slot {}", index + 1));
                slot.rows.push((
                    "Capacity".to_string(),
                    row.capacity.map(format_bytes).unwrap_or_else(|| "-".to_string()),
                ));
                slot.rows.push(("Speed".to_string(), optional(row.speed.map(|v| format!("{v} MHz")))));
                slot.rows.push((
                    "Configured speed".to_string(),
                    optional(row.configured_speed.map(|v| format!("{v} MHz"))),
                ));
                slot.rows.push(("Manufacturer".to_string(), text_or_dash(row.manufacturer.clone())));
                slot.rows.push(("Part number".to_string(), text_or_dash(row.part_number.clone())));
                slot.rows.push(("Serial number".to_string(), text_or_dash(row.serial_number.clone())));
                slot.rows.push(("Bank".to_string(), text_or_dash(row.bank_label.clone())));
                slot.rows.push(("Locator".to_string(), text_or_dash(row.device_locator.clone())));
                slot.rows.push((
                    "Form factor".to_string(),
                    row.form_factor.map(form_factor_name).unwrap_or("-").to_string(),
                ));
            }
        }
        Err(e) => report.errors.push(format!("Win32_PhysicalMemory: {e}")),
    }
}

fn gpu_cards(report: &mut Report) {
    match crate::hwmon::cimv2_query::<WmiVideo>(
        "SELECT Name, AdapterCompatibility, AdapterRAM, DriverVersion, DriverDate, VideoProcessor, VideoModeDescription, Status FROM Win32_VideoController",
    ) {
        Ok(rows) if !rows.is_empty() => {
            for (index, row) in rows.iter().enumerate() {
                let card = report.card("monitor", format!("Graphics adapter {}", index + 1));
                card.rows.push(("Name".to_string(), text_or_dash(row.name.clone())));
                card.rows.push(("Vendor".to_string(), text_or_dash(row.compatibility.clone())));
                card.rows.push(("Processor".to_string(), text_or_dash(row.video_processor.clone())));
                card.rows.push((
                    "Memory".to_string(),
                    row.adapter_ram
                        .filter(|v| *v > 0)
                        .map(|v| format_bytes(v as u64))
                        .unwrap_or_else(|| "-".to_string()),
                ));
                card.rows.push(("Driver version".to_string(), text_or_dash(row.driver_version.clone())));
                card.rows.push(("Driver date".to_string(), text_or_dash(row.driver_date.clone())));
                card.rows.push(("Video mode".to_string(), text_or_dash(row.video_mode.clone())));
                card.rows.push(("Status".to_string(), text_or_dash(row.status.clone())));
            }
        }
        Ok(_) => {
            report.errors.push("Win32_VideoController returned no adapters".to_string());
        }
        Err(e) => report.errors.push(format!("Win32_VideoController: {e}")),
    }
}

fn storage_cards(report: &mut Report) {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    for disk in disks.list() {
        let card = report.card("hard-drive", format!("Volume {}", disk.mount_point().to_string_lossy()));
        card.rows.push(("Name".to_string(), disk.name().to_string_lossy().to_string()));
        card.rows.push(("File system".to_string(), disk.file_system().to_string_lossy().to_string()));
        card.rows.push(("Total".to_string(), format_bytes(disk.total_space())));
        card.rows.push((
            "Available".to_string(),
            format_bytes(disk.available_space()),
        ));
        card.rows.push((
            "Used".to_string(),
            format_bytes(disk.total_space().saturating_sub(disk.available_space())),
        ));
        card.rows.push((
            "Removable".to_string(),
            if disk.is_removable() { "Yes" } else { "No" }.to_string(),
        ));
    }

    match crate::hwmon::cimv2_query::<WmiDisk>(
        "SELECT Model, DeviceID, InterfaceType, MediaType, Size, SerialNumber, FirmwareRevision, Partitions, Status FROM Win32_DiskDrive",
    ) {
        Ok(rows) => {
            for (index, row) in rows.iter().enumerate() {
                let card = report.card("disc", format!("Physical disk {}", index + 1));
                card.rows.push(("Model".to_string(), text_or_dash(row.model.clone())));
                card.rows.push(("Device".to_string(), text_or_dash(row.device_id.clone())));
                card.rows.push(("Interface".to_string(), text_or_dash(row.interface_type.clone())));
                card.rows.push(("Media".to_string(), text_or_dash(row.media_type.clone())));
                card.rows.push((
                    "Size".to_string(),
                    row.size.filter(|v| *v > 0).map(format_bytes).unwrap_or_else(|| "-".to_string()),
                ));
                card.rows.push(("Partitions".to_string(), optional(row.partitions)));
                card.rows.push(("Firmware".to_string(), text_or_dash(row.firmware.clone())));
                card.rows.push(("Serial number".to_string(), text_or_dash(row.serial_number.clone())));
                card.rows.push(("Status".to_string(), text_or_dash(row.status.clone())));
            }
        }
        Err(e) => report.errors.push(format!("Win32_DiskDrive: {e}")),
    }
}

fn board_card(report: &mut Report) {
    match crate::hwmon::cimv2_query::<WmiComputerSystem>(
        "SELECT Manufacturer, Model, SystemFamily, TotalPhysicalMemory FROM Win32_ComputerSystem",
    ) {
        Ok(rows) => {
            if let Some(row) = rows.first() {
                let card = report.card("boxes", "System");
                card.rows.push(("Manufacturer".to_string(), text_or_dash(row.manufacturer.clone())));
                card.rows.push(("Model".to_string(), text_or_dash(row.model.clone())));
                card.rows.push(("Family".to_string(), text_or_dash(row.family.clone())));
                card.rows.push((
                    "Installed memory".to_string(),
                    row.total_memory.filter(|v| *v > 0).map(format_bytes).unwrap_or_else(|| "-".to_string()),
                ));
            }
        }
        Err(e) => report.errors.push(format!("Win32_ComputerSystem: {e}")),
    }

    match crate::hwmon::cimv2_query::<WmiBaseBoard>(
        "SELECT Manufacturer, Product, Version, SerialNumber, Tag FROM Win32_BaseBoard",
    ) {
        Ok(rows) => {
            if let Some(row) = rows.first() {
                let card = report.card("microchip", "Motherboard");
                card.rows.push(("Manufacturer".to_string(), text_or_dash(row.manufacturer.clone())));
                card.rows.push(("Product".to_string(), text_or_dash(row.product.clone())));
                card.rows.push(("Version".to_string(), text_or_dash(row.version.clone())));
                card.rows.push(("Serial number".to_string(), text_or_dash(row.serial_number.clone())));
                card.rows.push(("Asset tag".to_string(), text_or_dash(row.tag.clone())));
            }
        }
        Err(e) => report.errors.push(format!("Win32_BaseBoard: {e}")),
    }
}

fn bios_card(report: &mut Report) {
    match crate::hwmon::cimv2_query::<WmiBios>(
        "SELECT Manufacturer, SMBIOSBIOSVersion, Version, ReleaseDate, SerialNumber, Caption FROM Win32_BIOS",
    ) {
        Ok(rows) => {
            if let Some(row) = rows.first() {
                let card = report.card("cpu", "BIOS");
                card.rows.push(("Manufacturer".to_string(), text_or_dash(row.manufacturer.clone())));
                card.rows.push(("SMBIOS version".to_string(), text_or_dash(row.smbios_version.clone())));
                card.rows.push(("Version".to_string(), text_or_dash(row.version.clone())));
                card.rows.push(("Release date".to_string(), text_or_dash(row.release_date.clone())));
                card.rows.push(("Serial number".to_string(), text_or_dash(row.serial_number.clone())));
                card.rows.push(("Caption".to_string(), text_or_dash(row.caption.clone())));
            }
        }
        Err(e) => report.errors.push(format!("Win32_BIOS: {e}")),
    }
}

fn os_card(report: &mut Report, sys: &sysinfo::System) {
    let card = report.card("monitor", "Operating system");
    card.rows.push((
        "Name".to_string(),
        sysinfo::System::long_os_version()
            .or_else(sysinfo::System::name)
            .unwrap_or_else(|| "-".to_string()),
    ));
    card.rows.push((
        "Host name".to_string(),
        sysinfo::System::host_name().unwrap_or_else(|| "-".to_string()),
    ));
    card.rows.push(("Uptime".to_string(), format_duration(sysinfo::System::uptime())));
    card.rows.push(("Processes".to_string(), sys.processes().len().to_string()));

    match crate::hwmon::cimv2_query::<WmiOperatingSystem>(
        "SELECT Caption, Version, BuildNumber, InstallDate, LastBootUpTime, OSArchitecture FROM Win32_OperatingSystem",
    ) {
        Ok(rows) => {
            if let Some(row) = rows.first() {
                card.rows.push(("Caption".to_string(), text_or_dash(row.caption.clone())));
                card.rows.push(("Version".to_string(), text_or_dash(row.version.clone())));
                card.rows.push(("Build".to_string(), text_or_dash(row.build_number.clone())));
                card.rows.push(("Architecture".to_string(), text_or_dash(row.architecture.clone())));
                card.rows.push(("Installed".to_string(), text_or_dash(row.install_date.clone())));
                card.rows.push(("Last boot".to_string(), text_or_dash(row.last_boot.clone())));
            }
        }
        Err(e) => report.errors.push(format!("Win32_OperatingSystem: {e}")),
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(HardwareInfo::default()));
}
