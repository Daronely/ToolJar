//! Battery tool.
//!
//! Combines three sources: `GetSystemPowerStatus` for the live charge state,
//! `powercfg /batteryreport /xml` for the design and full charge capacity, the
//! cycle count, chemistry and manufacture date, and WMI (`Win32_Battery` plus
//! the `MSBatteryClass` sensors) for the charge and discharge rate. Everything
//! is collected on a background job so the window stays responsive.

use egui::{Align2, Color32, Layout, RichText, Sense, Stroke, Ui, Vec2};
use std::time::Instant;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::format_duration;

#[derive(Clone, Copy, Default)]
struct PowerStatus {
    ac_line: u8,
    battery_flag: u8,
    percent: u8,
    system_flag: u8,
    life_time: u32,
    full_life_time: u32,
}

#[derive(Clone, Default)]
struct BatteryReport {
    device_name: Option<String>,
    manufacture_date: Option<String>,
    serial_number: Option<String>,
    chemistry: Option<String>,
    design_capacity: Option<u64>,
    full_charge_capacity: Option<u64>,
    cycle_count: Option<u64>,
    voltage: Option<u64>,
    scan_time: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiBattery {
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "DeviceID")]
    device_id: Option<String>,
    #[serde(rename = "Chemistry")]
    chemistry: Option<u16>,
    #[serde(rename = "DesignCapacity")]
    design_capacity: Option<u32>,
    #[serde(rename = "DesignVoltage")]
    design_voltage: Option<u64>,
    #[serde(rename = "FullChargeCapacity")]
    full_charge_capacity: Option<u32>,
    #[serde(rename = "EstimatedChargeRemaining")]
    charge_remaining: Option<u16>,
    #[serde(rename = "Status")]
    status: Option<String>,
}

#[derive(Clone, Default, serde::Deserialize)]
struct WmiBatteryClass {
    #[serde(rename = "ChargeRate")]
    charge_rate: Option<u32>,
    #[serde(rename = "DischargeRate")]
    discharge_rate: Option<u32>,
    #[serde(rename = "Voltage")]
    voltage: Option<u32>,
    #[serde(rename = "RemainingCapacity")]
    remaining_capacity: Option<u32>,
    #[serde(rename = "FullChargedCapacity")]
    full_charged_capacity: Option<u32>,
}

#[derive(Clone, Default)]
struct BatteryInfo {
    present: bool,
    power: Option<PowerStatus>,
    report: Option<BatteryReport>,
    wmi: Vec<WmiBattery>,
    sensors: Vec<WmiBatteryClass>,
    plan: Option<String>,
    notes: Vec<String>,
}

pub struct BatteryTool {
    job: Job<BatteryInfo>,
    info: BatteryInfo,
    loaded: bool,
    last_refresh: Instant,
}

impl Default for BatteryTool {
    fn default() -> Self {
        Self { job: Job::default(), info: BatteryInfo::default(), loaded: false, last_refresh: Instant::now() }
    }
}

impl BatteryTool {
    fn refresh(&mut self, ctx: &ToolCtx) {
        if !self.job.is_running() {
            self.last_refresh = Instant::now();
            self.job = Job::spawn(ctx.egui, collect);
        }
    }

    fn charge_percent(&self) -> Option<u8> {
        let from_power = self.info.power.filter(|p| p.percent != 255).map(|p| p.percent);
        if from_power.is_some() {
            return from_power;
        }
        self.info
            .wmi
            .first()
            .and_then(|b| b.charge_remaining)
            .map(|v| v.min(100) as u8)
    }

    fn is_charging(&self) -> bool {
        match &self.info.power {
            Some(power) => power.battery_flag & 8 != 0 || power.ac_line == 1,
            None => false,
        }
    }

    fn status_text(&self) -> String {
        let Some(power) = &self.info.power else {
            return self
                .info
                .wmi
                .first()
                .and_then(|b| b.status.clone())
                .unwrap_or_else(|| "Unknown".to_string());
        };
        if power.battery_flag & 128 != 0 {
            return "No battery".to_string();
        }
        let mut parts = Vec::new();
        if power.battery_flag & 8 != 0 {
            parts.push("Charging");
        } else if power.ac_line == 1 {
            parts.push("Plugged in, not charging");
        } else {
            parts.push("Discharging");
        }
        if power.battery_flag & 1 != 0 {
            parts.push("high");
        }
        if power.battery_flag & 2 != 0 {
            parts.push("low");
        }
        if power.battery_flag & 4 != 0 {
            parts.push("critical");
        }
        parts.join(", ")
    }

    fn design_capacity(&self) -> Option<u64> {
        self.info
            .report
            .as_ref()
            .and_then(|r| r.design_capacity)
            .or_else(|| self.info.wmi.first().and_then(|b| b.design_capacity.map(u64::from)))
    }

    fn full_capacity(&self) -> Option<u64> {
        self.info
            .report
            .as_ref()
            .and_then(|r| r.full_charge_capacity)
            .or_else(|| self.info.wmi.first().and_then(|b| b.full_charge_capacity.map(u64::from)))
    }

    fn health(&self) -> Option<f32> {
        let design = self.design_capacity()?;
        let full = self.full_capacity()?;
        if design == 0 {
            return None;
        }
        Some(((full as f64 / design as f64) * 100.0).clamp(0.0, 100.0) as f32)
    }

    fn cycle_count(&self) -> Option<u64> {
        self.info.report.as_ref().and_then(|r| r.cycle_count)
    }

    fn voltage_mv(&self) -> Option<u64> {
        self.info
            .report
            .as_ref()
            .and_then(|r| r.voltage)
            .or_else(|| self.info.sensors.first().and_then(|s| s.voltage.map(u64::from)))
            .or_else(|| self.info.wmi.first().and_then(|b| b.design_voltage))
    }

    fn rate_watts(&self) -> Option<(f32, bool)> {
        let sensor = self.info.sensors.first()?;
        if let Some(rate) = sensor.charge_rate.filter(|r| *r > 0) {
            return Some((rate as f32 / 1000.0, true));
        }
        if let Some(rate) = sensor.discharge_rate.filter(|r| *r > 0) {
            return Some((rate as f32 / 1000.0, false));
        }
        None
    }

    fn time_to_full(&self) -> Option<u64> {
        let sensor = self.info.sensors.first()?;
        let rate = sensor.charge_rate.filter(|r| *r > 0)? as u64;
        let full = sensor.full_charged_capacity? as u64;
        let remaining = sensor.remaining_capacity? as u64;
        if full <= remaining {
            return None;
        }
        Some(((full - remaining) * 3600) / rate)
    }

    fn runtime(&self) -> Option<u64> {
        let power = self.info.power.as_ref()?;
        if power.ac_line == 1 {
            return None;
        }
        if power.life_time == u32::MAX || power.life_time == 0 {
            return None;
        }
        Some(power.life_time as u64)
    }
}

impl Tool for BatteryTool {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "battery",
            "Battery",
            "Detailed battery health, capacity and power usage",
            "battery-charging",
            Tab::System,
        )
        .with_keywords(&["power", "charge", "health", "cycles"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if !self.loaded {
            self.loaded = true;
            self.refresh(ctx);
        }
        if let Some(info) = self.job.poll() {
            self.info = info;
        }

        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui::secondary_button(ui, "Refresh").clicked() {
                    self.refresh(ctx);
                }
                if self.job.is_running() {
                    ui.label(RichText::new("Reading sensors...").color(p.muted));
                }
                if let Some(plan) = &self.info.plan {
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        crate::icons::show(ui, "zap", 14.0, p.accent);
                        ui.label(RichText::new(plan).font(theme::font(12.0, "medium")).color(p.muted));
                    });
                }
            });
            for note in &self.info.notes {
                ui.label(RichText::new(note).font(theme::font(12.0, "medium")).color(p.muted));
            }
        });
        ui.add_space(8.0);

        if !self.info.present {
            ui::card(ui, |ui| {
                ui::empty_state(
                    ui,
                    "battery-charging",
                    "No battery detected",
                    "This machine does not expose a battery, so there is nothing to report.",
                );
            });
            return;
        }

        let percent = self.charge_percent().unwrap_or(0);
        let charging = self.is_charging();
        let width = ui.available_width();

        if width >= 620.0 {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(240.0);
                    ui::card(ui, |ui| {
                        draw_gauge(ui, percent, charging);
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(self.status_text())
                                    .font(theme::font(13.0, "semibold"))
                                    .color(p.text),
                            );
                        });
                    });
                });
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.set_width((width - 250.0).max(200.0));
                    self.status_card(ui);
                });
            });
        } else {
            ui::card(ui, |ui| {
                draw_gauge(ui, percent, charging);
                ui.add_space(6.0);
                ui.label(RichText::new(self.status_text()).font(theme::font(13.0, "semibold")).color(p.text));
            });
            ui.add_space(10.0);
            self.status_card(ui);
        }

        ui.add_space(10.0);
        self.capacity_card(ui);
        ui.add_space(10.0);
        self.details_card(ui);
    }
}

impl BatteryTool {
    fn status_card(&mut self, ui: &mut Ui) {
        let percent = self.charge_percent().unwrap_or(0);
        let ac = match self.info.power.map(|power| power.ac_line) {
            Some(1) => "Plugged in",
            Some(0) => "On battery",
            _ => "Unknown",
        };
        let runtime = self.runtime();
        let to_full = self.time_to_full();
        let rate = self.rate_watts();
        let voltage = self.voltage_mv();

        ui::card(ui, |ui| {
            ui::card_title(ui, "Power");
            ui.add_space(4.0);
            ui::kv_row(ui, "Power source", ac);
            ui::kv_row(ui, "Charge", &format!("{percent}%"));
            if let Some((watts, charging)) = rate {
                ui::kv_row(
                    ui,
                    if charging { "Charge rate" } else { "Discharge rate" },
                    &format!("{watts:.2} W"),
                );
            }
            if let Some(voltage) = voltage {
                ui::kv_row(ui, "Voltage", &format!("{:.2} V", voltage as f64 / 1000.0));
            }
            if let Some(seconds) = runtime {
                ui::kv_row(ui, "Estimated runtime", &format_duration(seconds));
            } else if let Some(seconds) = to_full {
                ui::kv_row(ui, "Time to full", &format_duration(seconds));
            }
            if let Some(power) = self.info.power {
                if power.system_flag & 1 != 0 {
                    ui::kv_row(ui, "Battery saver", "On");
                }
                if power.full_life_time != u32::MAX && power.full_life_time > 0 && power.ac_line == 0 {
                    ui::kv_row(ui, "Runtime when full", &format_duration(power.full_life_time as u64));
                }
            }
            ui::kv_row(ui, "Power plan", self.info.plan.as_deref().unwrap_or("Unknown"));
        });
    }

    fn capacity_card(&mut self, ui: &mut Ui) {
        let p = palette();
        let design = self.design_capacity();
        let full = self.full_capacity();
        let health = self.health();

        ui::card(ui, |ui| {
            ui::card_title(ui, "Capacity and health");
            ui.add_space(4.0);
            ui::kv_row(ui, "Design capacity", &format_capacity(design));
            ui::kv_row(ui, "Full charge capacity", &format_capacity(full));
            ui::kv_row(
                ui,
                "Health",
                &match health {
                    Some(value) => format!("{value:.1}%"),
                    None => "Unknown".to_string(),
                },
            );
            ui::kv_row(
                ui,
                "Wear level",
                &match health {
                    Some(value) => format!("{:.1}%", (100.0 - value).max(0.0)),
                    None => "Unknown".to_string(),
                },
            );
            ui::kv_row(
                ui,
                "Cycle count",
                &self.cycle_count().map(|v| v.to_string()).unwrap_or_else(|| "Unknown".to_string()),
            );
            if let Some(value) = health {
                ui.add_space(6.0);
                let color = if value >= 80.0 {
                    p.success
                } else if value >= 60.0 {
                    p.warning
                } else {
                    p.danger
                };
                ui::progress_bar(ui, value / 100.0, color);
            }
        });
    }

    fn details_card(&mut self, ui: &mut Ui) {
        let report = self.info.report.clone().unwrap_or_default();
        let wmi = self.info.wmi.first().cloned().unwrap_or_default();

        ui::card(ui, |ui| {
            ui::card_title(ui, "Battery details");
            ui.add_space(4.0);
            ui::kv_row(
                ui,
                "Name",
                report
                    .device_name
                    .as_deref()
                    .or(wmi.name.as_deref())
                    .unwrap_or("Unknown"),
            );
            ui::kv_row(
                ui,
                "Chemistry",
                report
                    .chemistry
                    .as_deref()
                    .map(str::to_string)
                    .or_else(|| wmi.chemistry.map(chemistry_name))
                    .unwrap_or_else(|| "Unknown".to_string())
                    .as_str(),
            );
            ui::kv_row(ui, "Manufacture date", report.manufacture_date.as_deref().unwrap_or("Unknown"));
            ui::kv_row(ui, "Serial number", report.serial_number.as_deref().unwrap_or("Unknown"));
            ui::kv_row(ui, "Device ID", wmi.device_id.as_deref().unwrap_or("Unknown"));
            ui::kv_row(ui, "Batteries", &self.info.wmi.len().max(1).to_string());
            ui::kv_row(ui, "Report generated", report.scan_time.as_deref().unwrap_or("Unknown"));
        });
    }
}

fn format_capacity(value: Option<u64>) -> String {
    match value {
        Some(mwh) if mwh > 0 => format!("{:.2} Wh", mwh as f64 / 1000.0),
        _ => "Unknown".to_string(),
    }
}

fn chemistry_name(value: u16) -> String {
    match value {
        1 => "Other".to_string(),
        2 => "Unknown".to_string(),
        3 => "Lead acid".to_string(),
        4 => "Nickel cadmium".to_string(),
        5 => "Nickel metal hydride".to_string(),
        6 => "Lithium ion".to_string(),
        7 => "Zinc air".to_string(),
        8 => "Lithium polymer".to_string(),
        _ => "Unknown".to_string(),
    }
}

fn draw_gauge(ui: &mut Ui, percent: u8, charging: bool) {
    let p = palette();
    let size = Vec2::new(190.0, 78.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let body = egui::Rect::from_min_size(rect.min, Vec2::new(size.x - 12.0, size.y));
    let nub = egui::Rect::from_min_size(
        egui::pos2(body.right(), rect.center().y - 14.0),
        Vec2::new(10.0, 28.0),
    );
    ui.painter().rect_stroke(body, theme::rounding(10), Stroke::new(2.0_f32, p.muted));
    ui.painter().rect_filled(nub, theme::rounding(3), p.muted);

    let inner = body.shrink(7.0);
    let fill = (percent as f32 / 100.0).clamp(0.0, 1.0);
    let color: Color32 = if fill > 0.5 {
        p.success
    } else if fill > 0.2 {
        p.warning
    } else {
        p.danger
    };
    if fill > 0.0 {
        let filled = egui::Rect::from_min_size(inner.min, Vec2::new(inner.width() * fill, inner.height()));
        ui.painter().rect_filled(filled, theme::rounding(5), color);
    }
    if charging {
        crate::icons::paint_at(ui, inner.shrink(10.0), "zap", p.on_accent);
    }
    ui.painter().text(
        body.center(),
        Align2::CENTER_CENTER,
        format!("{percent}%"),
        theme::font(20.0, "bold"),
        p.text,
    );
}

// -------------------------------------------------------------- collection

fn collect() -> BatteryInfo {
    let mut info = BatteryInfo::default();
    info.power = read_power_status();

    match read_battery_report() {
        Ok(report) => info.report = Some(report),
        Err(e) => info.notes.push(e),
    }

    match crate::hwmon::cimv2_query::<WmiBattery>(
        "SELECT Name, DeviceID, Chemistry, DesignCapacity, DesignVoltage, FullChargeCapacity, EstimatedChargeRemaining, Status FROM Win32_Battery",
    ) {
        Ok(rows) => info.wmi = rows,
        Err(e) => info.notes.push(format!("Win32_Battery is not available: {e}")),
    }

    match crate::hwmon::wmi_query::<WmiBatteryClass>(
        "root\\WMI",
        "SELECT ChargeRate, DischargeRate, Voltage, RemainingCapacity, FullChargedCapacity FROM MSBatteryClass",
    ) {
        Ok(rows) => info.sensors = rows,
        Err(_) => {}
    }

    info.plan = read_power_plan();

    let has_report_battery = info
        .report
        .as_ref()
        .map(|r| r.design_capacity.is_some() || r.device_name.is_some())
        .unwrap_or(false);
    let flag_says_battery = info.power.map(|p| p.battery_flag & 128 == 0).unwrap_or(false);
    info.present = has_report_battery || !info.wmi.is_empty() || flag_says_battery;
    info
}

#[cfg(windows)]
fn read_power_status() -> Option<PowerStatus> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut status).ok()? };
    Some(PowerStatus {
        ac_line: status.ACLineStatus,
        battery_flag: status.BatteryFlag,
        percent: status.BatteryLifePercent,
        system_flag: status.SystemStatusFlag,
        life_time: status.BatteryLifeTime,
        full_life_time: status.BatteryFullLifeTime,
    })
}

#[cfg(not(windows))]
fn read_power_status() -> Option<PowerStatus> {
    let capacity = std::fs::read_to_string("/sys/class/power_supply/BAT0/capacity").ok()?;
    let percent = capacity.trim().parse::<u8>().ok()?;
    let status = std::fs::read_to_string("/sys/class/power_supply/BAT0/status").unwrap_or_default();
    let charging = status.trim().eq_ignore_ascii_case("charging");
    Some(PowerStatus {
        ac_line: if charging { 1 } else { 0 },
        battery_flag: if charging { 8 } else { 0 },
        percent,
        system_flag: 0,
        life_time: 0,
        full_life_time: 0,
    })
}

fn read_battery_report() -> Result<BatteryReport, String> {
    let path = std::env::temp_dir().join("tooljar-battery-report.xml");
    let _ = std::fs::remove_file(&path);
    let output = std::process::Command::new("powercfg")
        .arg("/batteryreport")
        .arg("/xml")
        .arg("/output")
        .arg(&path)
        .output()
        .map_err(|e| format!("Could not run powercfg: {e}"))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if message.is_empty() {
            "powercfg /batteryreport failed".to_string()
        } else {
            format!("powercfg /batteryreport failed: {message}")
        });
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("Could not read the battery report: {e}"))?;
    let _ = std::fs::remove_file(&path);
    Ok(parse_report(&text))
}

fn parse_report(xml: &str) -> BatteryReport {
    use quick_xml::events::Event;

    let mut report = BatteryReport::default();
    let mut reader = quick_xml::Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                stack.push(String::from_utf8_lossy(e.name().as_ref()).to_string());
            }
            Ok(Event::Empty(e)) => {
                stack.push(String::from_utf8_lossy(e.name().as_ref()).to_string());
                stack.pop();
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(e)) => {
                let text = match e.unescape() {
                    Ok(value) => value.to_string(),
                    Err(_) => continue,
                };
                if text.is_empty() {
                    continue;
                }
                let Some(tag) = stack.last() else {
                    continue;
                };
                let in_battery = stack.iter().any(|t| t == "Battery");
                if !in_battery && tag != "ScanTime" {
                    continue;
                }
                match tag.as_str() {
                    "DesignCapacity" => report.design_capacity = text.parse::<u64>().ok(),
                    "FullChargeCapacity" => report.full_charge_capacity = text.parse::<u64>().ok(),
                    "CycleCount" => report.cycle_count = text.parse::<u64>().ok(),
                    "Voltage" => report.voltage = text.parse::<u64>().ok(),
                    "Chemistry" => report.chemistry = Some(text),
                    "ManufactureDate" => report.manufacture_date = Some(text),
                    "SerialNumber" => report.serial_number = Some(text),
                    "DeviceName" => report.device_name = Some(text),
                    "ScanTime" => report.scan_time = Some(text),
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    report
}

fn read_power_plan() -> Option<String> {
    let output = std::process::Command::new("powercfg").arg("/getactivescheme").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let start = text.find('(')?;
    let end = text[start..].find(')')? + start;
    Some(text[start + 1..end].trim().to_string())
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(BatteryTool::default()));
}
