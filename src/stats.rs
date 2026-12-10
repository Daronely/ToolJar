//! Background system sampler.
//!
//! A single thread refreshes CPU, memory, disk, network and temperature data
//! once per second and publishes an immutable [`Snapshot`]. The dashboard,
//! the floating overlay and several tools read from the same handle, so the
//! whole application shares one sampling loop.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HISTORY_LEN: usize = 60;

#[derive(Clone, Debug)]
pub struct DiskStat {
    pub name: String,
    pub mount: String,
    pub file_system: String,
    pub total: u64,
    pub available: u64,
    pub removable: bool,
}

impl DiskStat {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

#[derive(Clone, Debug)]
pub struct NetStat {
    pub name: String,
    pub rx_rate: f64,
    pub tx_rate: f64,
    pub total_rx: u64,
    pub total_tx: u64,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub cpu_usage: f32,
    pub cpu_cores: Vec<f32>,
    pub cpu_brand: String,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub disks: Vec<DiskStat>,
    pub nets: Vec<NetStat>,
    pub rx_rate: f64,
    pub tx_rate: f64,
    pub cpu_temp: Option<f32>,
    /// Name of the sensor that produced `cpu_temp`, empty when unknown.
    pub temp_source: String,
    pub temps: Vec<(String, f32)>,
    pub uptime: u64,
    pub process_count: usize,
    pub host_name: String,
    pub os_name: String,
    pub cpu_history: Vec<f32>,
    pub rx_history: Vec<f32>,
    pub tx_history: Vec<f32>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            cpu_usage: 0.0,
            cpu_cores: Vec::new(),
            cpu_brand: String::new(),
            mem_used: 0,
            mem_total: 0,
            swap_used: 0,
            swap_total: 0,
            disks: Vec::new(),
            nets: Vec::new(),
            rx_rate: 0.0,
            tx_rate: 0.0,
            cpu_temp: None,
            temp_source: String::new(),
            temps: Vec::new(),
            uptime: 0,
            process_count: 0,
            host_name: String::new(),
            os_name: String::new(),
            cpu_history: Vec::new(),
            rx_history: Vec::new(),
            tx_history: Vec::new(),
        }
    }
}

impl Snapshot {
    pub fn mem_percent(&self) -> f32 {
        crate::util::percent(self.mem_used as f64, self.mem_total as f64)
    }
}

/// Shared handle to the latest snapshot.
#[derive(Clone)]
pub struct StatsHandle {
    shared: Arc<Mutex<Snapshot>>,
}

impl StatsHandle {
    /// Start the sampling thread and return a handle to it.
    pub fn start() -> Self {
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let handle = Self { shared: shared.clone() };
        std::thread::Builder::new()
            .name("tooljar-stats".into())
            .spawn(move || sampler(shared))
            .ok();
        handle
    }

    /// Read the latest snapshot with a closure (cheap, no allocation).
    pub fn read<R>(&self, f: impl FnOnce(&Snapshot) -> R) -> R {
        let guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    /// Copy of the latest snapshot.
    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn push_history(buf: &mut Vec<f32>, value: f32) {
    buf.push(value);
    if buf.len() > HISTORY_LEN {
        buf.remove(0);
    }
}

fn sampler(shared: Arc<Mutex<Snapshot>>) {
    let mut sys = sysinfo::System::new_all();
    let mut disks = sysinfo::Disks::new_with_refreshed_list();
    let mut networks = sysinfo::Networks::new_with_refreshed_list();
    let mut components = sysinfo::Components::new_with_refreshed_list();

    // Prime the CPU counters so the first published usage is meaningful.
    sys.refresh_cpu_usage();
    let mut last_net = Instant::now();
    let mut tick: u64 = 0;

    loop {
        std::thread::sleep(Duration::from_millis(1000));
        tick += 1;

        sys.refresh_cpu_usage();
        sys.refresh_memory();
        if tick % 3 == 0 {
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
        }
        if tick % 5 == 0 {
            disks.refresh_list();
        } else {
            disks.refresh();
        }
        networks.refresh();
        components.refresh();

        let elapsed = last_net.elapsed().as_secs_f64().max(0.001);
        last_net = Instant::now();

        let cpu_usage = sys.global_cpu_usage();
        let cpu_cores: Vec<f32> = sys.cpus().iter().map(|c| c.cpu_usage()).collect();
        let cpu_brand = sys.cpus().first().map(|c| c.brand().to_string()).unwrap_or_default();

        let mut nets = Vec::new();
        let mut rx_rate = 0.0;
        let mut tx_rate = 0.0;
        for (name, data) in networks.list() {
            let rx = data.received() as f64 / elapsed;
            let tx = data.transmitted() as f64 / elapsed;
            rx_rate += rx;
            tx_rate += tx;
            nets.push(NetStat {
                name: name.clone(),
                rx_rate: rx,
                tx_rate: tx,
                total_rx: data.total_received(),
                total_tx: data.total_transmitted(),
            });
        }
        nets.sort_by(|a, b| a.name.cmp(&b.name));

        let disk_stats: Vec<DiskStat> = disks
            .list()
            .iter()
            .map(|d| DiskStat {
                name: d.name().to_string_lossy().to_string(),
                mount: d.mount_point().to_string_lossy().to_string(),
                file_system: d.file_system().to_string_lossy().to_string(),
                total: d.total_space(),
                available: d.available_space(),
                removable: d.is_removable(),
            })
            .collect();

        // Hardware sensors that the cross platform backend cannot see.
        let sensors = crate::hwmon::sensors();
        let mut temps: Vec<(String, f32)> = sensors
            .iter()
            .map(|s| (format!("{} ({})", s.label, s.source), s.celsius))
            .collect();
        for component in components.list() {
            let value = component.temperature();
            if value > 5.0 && !temps.iter().any(|(label, _)| label.starts_with(component.label())) {
                temps.push((component.label().to_string(), value));
            }
        }

        let cpu_temp = crate::hwmon::cpu_temperature().or_else(|| {
            temps
                .iter()
                .find(|(label, _)| {
                    let l = label.to_lowercase();
                    l.contains("cpu") || l.contains("package") || l.contains("core")
                })
                .map(|(_, t)| *t)
        });
        let temp_source = crate::hwmon::cpu_reading().map(|r| r.source.to_string()).unwrap_or_default();

        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.cpu_usage = cpu_usage;
        guard.cpu_cores = cpu_cores;
        guard.cpu_brand = cpu_brand;
        guard.mem_used = sys.used_memory();
        guard.mem_total = sys.total_memory();
        guard.swap_used = sys.used_swap();
        guard.swap_total = sys.total_swap();
        guard.disks = disk_stats;
        guard.nets = nets;
        guard.rx_rate = rx_rate;
        guard.tx_rate = tx_rate;
        guard.temps = temps;
        guard.cpu_temp = cpu_temp;
        guard.temp_source = temp_source;
        guard.uptime = sysinfo::System::uptime();
        guard.process_count = sys.processes().len();
        guard.host_name = sysinfo::System::host_name().unwrap_or_default();
        guard.os_name = sysinfo::System::long_os_version().unwrap_or_else(|| sysinfo::System::name().unwrap_or_default());

        let (cpu, rx, tx) = (guard.cpu_usage, rx_rate as f32, tx_rate as f32);
        push_history(&mut guard.cpu_history, cpu);
        push_history(&mut guard.rx_history, rx);
        push_history(&mut guard.tx_history, tx);
        drop(guard);
    }
}

/// A small ring buffer of samples, handy for sparklines.
#[derive(Clone, Debug, Default)]
pub struct History {
    values: VecDeque<f32>,
}

impl History {
    pub fn new() -> Self {
        Self { values: VecDeque::new() }
    }

    pub fn push(&mut self, value: f32) {
        self.values.push_back(value);
        while self.values.len() > HISTORY_LEN {
            self.values.pop_front();
        }
    }

    pub fn values(&self) -> Vec<f32> {
        self.values.iter().copied().collect()
    }

    pub fn max(&self) -> f32 {
        self.values.iter().copied().fold(0.0, f32::max)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}
