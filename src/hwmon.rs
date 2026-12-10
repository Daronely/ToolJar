//! Hardware sensors and small WMI helpers.
//!
//! The cross platform backend does not expose CPU temperature on Windows, so
//! it is read from WMI. Several sources are tried in order of reliability and
//! the first one that answers with a plausible value wins. The result is
//! cached for a few seconds because every WMI query is expensive.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A temperature reading together with the sensor that produced it.
#[derive(Clone, Debug)]
pub struct TempReading {
    pub label: String,
    pub celsius: f32,
    pub source: &'static str,
}

struct Cache {
    cpu: Option<TempReading>,
    sensors: Vec<TempReading>,
    at: Option<Instant>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache { cpu: None, sensors: Vec::new(), at: None }))
}

/// A reading is only trusted when it is physically plausible. Several
/// machines report 0 °C or 2732 (the raw kelvin value) when no sensor exists.
fn plausible(celsius: f32) -> bool {
    (5.0..=125.0).contains(&celsius)
}

fn refresh() -> (Option<TempReading>, Vec<TempReading>) {
    let sensors = read_sensors();
    let cpu = sensors
        .iter()
        .filter(|s| {
            let name = s.label.to_lowercase();
            name.contains("cpu") || name.contains("package") || name.contains("core") || name.contains("tctl")
        })
        .max_by(|a, b| a.celsius.partial_cmp(&b.celsius).unwrap_or(std::cmp::Ordering::Equal))
        .cloned();
    (cpu, sensors)
}

fn current() -> (Option<TempReading>, Vec<TempReading>) {
    const TTL: Duration = Duration::from_secs(5);
    {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = guard.at {
            if at.elapsed() < TTL {
                return (guard.cpu.clone(), guard.sensors.clone());
            }
        }
    }
    let (cpu, sensors) = refresh();
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.cpu = cpu.clone();
    guard.sensors = sensors.clone();
    guard.at = Some(Instant::now());
    (cpu, sensors)
}

/// CPU temperature in degrees Celsius, when the hardware exposes it.
pub fn cpu_temperature() -> Option<f32> {
    current().0.map(|reading| reading.celsius)
}

/// CPU temperature with the name of the sensor that produced it.
pub fn cpu_reading() -> Option<TempReading> {
    current().0
}

/// Every temperature sensor ToolJar can see.
pub fn sensors() -> Vec<TempReading> {
    current().1
}

#[cfg(windows)]
fn read_sensors() -> Vec<TempReading> {
    let mut out: Vec<TempReading> = Vec::new();

    // LibreHardwareMonitor and OpenHardwareMonitor expose every sensor of the
    // board. They are the most accurate source when one of them is running.
    #[derive(serde::Deserialize)]
    struct Sensor {
        #[serde(rename = "Name")]
        name: String,
        #[serde(rename = "Value")]
        value: f32,
    }
    for (namespace, source) in [
        ("root\\LibreHardwareMonitor", "LibreHardwareMonitor"),
        ("root\\OpenHardwareMonitor", "OpenHardwareMonitor"),
    ] {
        let query = "SELECT Name, Value FROM Sensor WHERE SensorType = 'Temperature'";
        if let Ok(found) = wmi_query::<Sensor>(namespace, query) {
            for sensor in found {
                if plausible(sensor.value) {
                    out.push(TempReading {
                        label: sensor.name,
                        celsius: sensor.value,
                        source,
                    });
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }

    // ACPI thermal zones: the value is expressed in tenths of a kelvin.
    #[derive(serde::Deserialize)]
    struct ThermalZone {
        #[serde(rename = "CurrentTemperature")]
        current_temperature: u32,
        #[serde(rename = "InstanceName")]
        instance_name: Option<String>,
    }
    if let Ok(zones) = wmi_query::<ThermalZone>(
        "root\\WMI",
        "SELECT CurrentTemperature, InstanceName FROM MSAcpi_ThermalZoneTemperature",
    ) {
        for zone in zones {
            let celsius = zone.current_temperature as f32 / 10.0 - 273.15;
            if plausible(celsius) {
                out.push(TempReading {
                    label: zone.instance_name.unwrap_or_else(|| "ACPI thermal zone".to_string()),
                    celsius,
                    source: "ACPI thermal zone",
                });
            }
        }
        if !out.is_empty() {
            return out;
        }
    }

    // Last resort: the generic probe class, which only a few drivers fill in.
    #[derive(serde::Deserialize)]
    struct Probe {
        #[serde(rename = "Name")]
        name: Option<String>,
        #[serde(rename = "CurrentReading")]
        current_reading: Option<f32>,
    }
    if let Ok(probes) = cimv2_query::<Probe>("SELECT Name, CurrentReading FROM Win32_TemperatureProbe") {
        for probe in probes {
            if let Some(reading) = probe.current_reading {
                if plausible(reading) {
                    out.push(TempReading {
                        label: probe.name.unwrap_or_else(|| "Temperature probe".to_string()),
                        celsius: reading,
                        source: "Win32_TemperatureProbe",
                    });
                }
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn read_sensors() -> Vec<TempReading> {
    // Development fallback: read the Linux thermal zones when present.
    let mut out = Vec::new();
    for (index, path) in [
        "/sys/class/thermal/thermal_zone0/temp",
        "/sys/class/hwmon/hwmon0/temp1_input",
    ]
    .iter()
    .enumerate()
    {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(raw) = text.trim().parse::<f32>() {
                let celsius = raw / 1000.0;
                if plausible(celsius) {
                    out.push(TempReading {
                        label: format!("CPU zone {index}"),
                        celsius,
                        source: "sysfs",
                    });
                }
            }
        }
    }
    out
}

/// Run a WQL query against a WMI namespace and deserialize the rows.
#[cfg(windows)]
pub fn wmi_query<T: serde::de::DeserializeOwned>(namespace: &str, wql: &str) -> Result<Vec<T>, String> {
    let com = wmi::COMLibrary::new().map_err(|e| e.to_string())?;
    let connection = wmi::WMIConnection::with_namespace_path(namespace, com).map_err(|e| e.to_string())?;
    connection.raw_query(wql).map_err(|e| e.to_string())
}

/// Run a WQL query against the default `root\CIMV2` namespace.
#[cfg(windows)]
pub fn cimv2_query<T: serde::de::DeserializeOwned>(wql: &str) -> Result<Vec<T>, String> {
    wmi_query("root\\CIMV2", wql)
}

#[cfg(not(windows))]
pub fn wmi_query<T: serde::de::DeserializeOwned>(_namespace: &str, _wql: &str) -> Result<Vec<T>, String> {
    Err("WMI is only available on Windows".to_string())
}

#[cfg(not(windows))]
pub fn cimv2_query<T: serde::de::DeserializeOwned>(_wql: &str) -> Result<Vec<T>, String> {
    Err("WMI is only available on Windows".to_string())
}
