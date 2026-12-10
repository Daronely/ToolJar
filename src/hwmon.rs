//! Hardware sensors and small WMI helpers.
//!
//! CPU temperature is not exposed by the cross platform backend on Windows,
//! so it is read from WMI (ACPI thermal zones, or LibreHardwareMonitor when
//! that service is running) and cached for a few seconds.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Cache {
    value: Option<f32>,
    at: Option<Instant>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache { value: None, at: None }))
}

/// CPU temperature in degrees Celsius, when the hardware exposes it.
pub fn cpu_temperature() -> Option<f32> {
    const TTL: Duration = Duration::from_secs(10);
    {
        let guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = guard.at {
            if at.elapsed() < TTL {
                return guard.value;
            }
        }
    }
    let value = read_cpu_temperature();
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.value = value;
    guard.at = Some(Instant::now());
    value
}

#[cfg(windows)]
fn read_cpu_temperature() -> Option<f32> {
    #[derive(serde::Deserialize)]
    struct ThermalZone {
        #[serde(rename = "CurrentTemperature")]
        current_temperature: u32,
    }

    // ACPI thermal zone: value is expressed in tenths of a kelvin.
    if let Ok(zones) = wmi_query::<ThermalZone>("root\\WMI", "SELECT CurrentTemperature FROM MSAcpi_ThermalZoneTemperature") {
        let mut best: Option<f32> = None;
        for zone in zones {
            let celsius = zone.current_temperature as f32 / 10.0 - 273.15;
            if celsius > -40.0 && celsius < 150.0 {
                best = Some(best.map_or(celsius, |b: f32| b.max(celsius)));
            }
        }
        if best.is_some() {
            return best;
        }
    }

    // LibreHardwareMonitor / OpenHardwareMonitor expose richer sensors.
    #[derive(serde::Deserialize)]
    struct Sensor {
        #[serde(rename = "Name")]
        name: String,
        #[serde(rename = "Value")]
        value: f32,
    }
    for ns in ["root\\LibreHardwareMonitor", "root\\OpenHardwareMonitor"] {
        let query = "SELECT Name, Value FROM Sensor WHERE SensorType = 'Temperature'";
        if let Ok(sensors) = wmi_query::<Sensor>(ns, query) {
            let mut best: Option<f32> = None;
            for s in sensors {
                let name = s.name.to_lowercase();
                if name.contains("cpu") || name.contains("package") || name.contains("core") {
                    best = Some(best.map_or(s.value, |b: f32| b.max(s.value)));
                }
            }
            if best.is_some() {
                return best;
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn read_cpu_temperature() -> Option<f32> {
    // Development fallback: read the Linux thermal zone when present.
    for path in ["/sys/class/thermal/thermal_zone0/temp", "/sys/class/hwmon/hwmon0/temp1_input"] {
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(raw) = text.trim().parse::<f32>() {
                return Some(raw / 1000.0);
            }
        }
    }
    None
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
