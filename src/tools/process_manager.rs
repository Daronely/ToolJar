//! Process Manager tool.
//!
//! Shows every running process with sortable columns, a parent/child tree and
//! a details panel. Actions go beyond the Windows Task Manager: killing a whole
//! process tree, suspend/resume, priority classes and per core CPU affinity.
//! All sampling runs on a background job, so the window never freezes.

use egui::{Color32, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::TimeZone;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::{format_bytes, format_duration, format_rate, truncate_middle};

const ROW_H: f32 = 22.0;

/// Win32 priority class values (kept here so the UI code stays platform free).
const PRIORITIES: [(u32, &str); 5] = [
    (0x0000_0040, "Idle"),
    (0x0000_4000, "Below normal"),
    (0x0000_0020, "Normal"),
    (0x0000_8000, "Above normal"),
    (0x0000_0080, "High"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortKey {
    Name,
    Pid,
    Cpu,
    Memory,
    Read,
    Write,
    Threads,
    Started,
    Status,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filter {
    All,
    User,
    System,
}

impl Filter {
    const ALL: [Filter; 3] = [Filter::All, Filter::User, Filter::System];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All processes",
            Filter::User => "User processes",
            Filter::System => "System processes",
        }
    }
}

#[derive(Clone, Copy)]
struct SortState {
    key: SortKey,
    ascending: bool,
}

impl Default for SortState {
    fn default() -> Self {
        Self { key: SortKey::Cpu, ascending: false }
    }
}

#[derive(Clone, Default)]
struct ProcRow {
    pid: u32,
    parent: Option<u32>,
    name: String,
    exe: String,
    cmd: String,
    cwd: String,
    cpu: f32,
    memory: u64,
    virtual_memory: u64,
    read_rate: f64,
    write_rate: f64,
    total_read: u64,
    total_written: u64,
    threads: u32,
    start_time: u64,
    run_time: u64,
    status: String,
    is_system: bool,
}

#[derive(Clone, Default)]
struct Snapshot {
    rows: Vec<ProcRow>,
    cpu_total: f32,
    mem_used: u64,
    mem_total: u64,
}

#[derive(Clone, Default)]
struct TcpConn {
    local: String,
    remote: String,
    state: String,
}

#[derive(Clone, Copy)]
enum Pending {
    Kill(u32),
    KillTree(u32),
    Suspend(u32),
    Resume(u32),
    Priority(u32, u32),
    Affinity(u32, usize),
}

struct Col {
    key: SortKey,
    title: &'static str,
    width: f32,
    right: bool,
}

/// Owns the sysinfo system so CPU and disk deltas stay meaningful.
struct Sampler {
    sys: sysinfo::System,
    last: Instant,
}

impl Sampler {
    fn new() -> Self {
        let mut sys = sysinfo::System::new_all();
        sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, refresh_kind());
        Self { sys, last: Instant::now() }
    }

    fn snapshot(&mut self) -> Snapshot {
        self.sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, refresh_kind());
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();

        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64().max(0.05);
        self.last = now;

        let threads = thread_counts();
        let mut rows = Vec::with_capacity(self.sys.processes().len());
        for (pid, proc) in self.sys.processes() {
            let usage = proc.disk_usage();
            let pid_u32 = pid.as_u32();
            let name = proc.name().to_string_lossy().to_string();
            let exe = proc.exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
            let session = proc.session_id().map(|p| p.as_u32());
            let thread_count = threads
                .get(&pid_u32)
                .copied()
                .unwrap_or_else(|| proc.tasks().map(|t| t.len() as u32).unwrap_or(0));
            rows.push(ProcRow {
                pid: pid_u32,
                parent: proc.parent().map(|p| p.as_u32()),
                is_system: classify(session, &exe, &name),
                name,
                exe,
                cmd: proc
                    .cmd()
                    .iter()
                    .map(|a| a.to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join(" "),
                cwd: proc.cwd().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
                cpu: proc.cpu_usage(),
                memory: proc.memory(),
                virtual_memory: proc.virtual_memory(),
                read_rate: usage.read_bytes as f64 / elapsed,
                write_rate: usage.written_bytes as f64 / elapsed,
                total_read: usage.total_read_bytes,
                total_written: usage.total_written_bytes,
                threads: thread_count,
                start_time: proc.start_time(),
                run_time: proc.run_time(),
                status: format!("{:?}", proc.status()),
            });
        }

        Snapshot {
            rows,
            cpu_total: self.sys.global_cpu_usage(),
            mem_used: self.sys.used_memory(),
            mem_total: self.sys.total_memory(),
        }
    }
}

fn refresh_kind() -> sysinfo::ProcessRefreshKind {
    sysinfo::ProcessRefreshKind::new()
        .with_cpu()
        .with_memory()
        .with_disk_usage()
        .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
        .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
        .with_cwd(sysinfo::UpdateKind::OnlyIfNotSet)
}

/// Session 0 holds the services; everything running there is a system process.
fn classify(session: Option<u32>, exe: &str, name: &str) -> bool {
    if session == Some(0) {
        return true;
    }
    let path = exe.to_lowercase();
    if path.starts_with("c:\\windows\\") || path.starts_with("\\\\?\\c:\\windows\\") {
        return true;
    }
    matches!(
        name.to_lowercase().as_str(),
        "system"
            | "registry"
            | "idle"
            | "memory compression"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "svchost.exe"
            | "fontdrvhost.exe"
            | "dwm.exe"
            | "spoolsv.exe"
    )
}

pub struct ProcessManager {
    sampler: Arc<Mutex<Option<Sampler>>>,
    job: Job<Snapshot>,
    snapshot: Snapshot,
    last_refresh: Instant,
    force_refresh: bool,
    refresh_ms: u64,

    search: String,
    filter: Filter,
    tree: bool,
    sort: SortState,

    selected: Option<u32>,
    suspended: HashSet<u32>,

    control_pid: Option<u32>,
    priority_class: Option<u32>,
    affinity_mask: usize,
    affinity_system: usize,
    affinity_error: Option<String>,

    tcp_job: Job<Result<Vec<TcpConn>, String>>,
    tcp_pid: Option<u32>,
    tcp_at: Option<Instant>,
    tcp_rows: Vec<TcpConn>,
    tcp_error: Option<String>,

    confirm: ui::Confirm,
    confirm_action: Option<Pending>,
    pending_action: Option<Pending>,
}

impl Default for ProcessManager {
    fn default() -> Self {
        Self {
            sampler: Arc::new(Mutex::new(None)),
            job: Job::default(),
            snapshot: Snapshot::default(),
            last_refresh: Instant::now(),
            force_refresh: true,
            refresh_ms: 1000,
            search: String::new(),
            filter: Filter::All,
            tree: false,
            sort: SortState::default(),
            selected: None,
            suspended: HashSet::new(),
            control_pid: None,
            priority_class: None,
            affinity_mask: 0,
            affinity_system: 0,
            affinity_error: None,
            tcp_job: Job::default(),
            tcp_pid: None,
            tcp_at: None,
            tcp_rows: Vec::new(),
            tcp_error: None,
            confirm: ui::Confirm::new("End process", "Are you sure?"),
            confirm_action: None,
            pending_action: None,
        }
    }
}

impl ProcessManager {
    fn tick(&mut self, ctx: &ToolCtx) {
        let refresh_ms = ctx.config.process_refresh_ms.clamp(250, 10_000);
        self.refresh_ms = refresh_ms;
        let interval = Duration::from_millis(refresh_ms);

        if !self.job.is_running() && (self.force_refresh || self.last_refresh.elapsed() >= interval) {
            self.force_refresh = false;
            self.last_refresh = Instant::now();
            let sampler = self.sampler.clone();
            self.job = Job::spawn(ctx.egui, move || {
                let mut guard = sampler.lock().unwrap_or_else(|e| e.into_inner());
                let sampler = guard.get_or_insert_with(Sampler::new);
                sampler.snapshot()
            });
        }
        if let Some(snapshot) = self.job.poll() {
            self.snapshot = snapshot;
        }

        // Priority class and affinity are cheap single calls, read when the
        // selection changes.
        if self.control_pid != self.selected {
            self.control_pid = self.selected;
            self.priority_class = None;
            self.affinity_mask = 0;
            self.affinity_system = 0;
            self.affinity_error = None;
            if let Some(pid) = self.selected {
                self.priority_class = get_priority(pid);
                match get_affinity(pid) {
                    Ok((process_mask, system_mask)) => {
                        self.affinity_mask = process_mask;
                        self.affinity_system = system_mask;
                    }
                    Err(e) => self.affinity_error = Some(e),
                }
            }
        }

        // TCP connections of the selected process, refreshed every few seconds.
        if let Some(pid) = self.selected {
            let stale = self.tcp_pid != Some(pid)
                || self.tcp_at.map(|at| at.elapsed() > Duration::from_secs(5)).unwrap_or(true);
            if stale && !self.tcp_job.is_running() {
                self.tcp_pid = Some(pid);
                self.tcp_at = Some(Instant::now());
                self.tcp_job = Job::spawn(ctx.egui, move || tcp_connections(pid));
            }
        }
        if let Some(result) = self.tcp_job.poll() {
            match result {
                Ok(rows) => {
                    self.tcp_rows = rows;
                    self.tcp_error = None;
                }
                Err(e) => {
                    self.tcp_rows.clear();
                    self.tcp_error = Some(e);
                }
            }
        }

        if self.job.is_running() || self.tcp_job.is_running() {
            ctx.egui.request_repaint_after(Duration::from_millis(120));
        } else {
            ctx.egui.request_repaint_after(interval);
        }
    }

    fn row_by_pid(&self, pid: u32) -> Option<&ProcRow> {
        self.snapshot.rows.iter().find(|r| r.pid == pid)
    }

    fn name_of(&self, pid: u32) -> String {
        self.row_by_pid(pid).map(|r| r.name.clone()).unwrap_or_else(|| format!("PID {pid}"))
    }

    fn descendants(&self, pid: u32) -> Vec<u32> {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for row in &self.snapshot.rows {
            if let Some(parent) = row.parent {
                children.entry(parent).or_default().push(row.pid);
            }
        }
        let mut out = Vec::new();
        let mut seen: HashSet<u32> = HashSet::new();
        seen.insert(pid);
        let mut stack = vec![pid];
        while let Some(current) = stack.pop() {
            if let Some(kids) = children.get(&current) {
                for kid in kids {
                    if seen.insert(*kid) {
                        out.push(*kid);
                        stack.push(*kid);
                    }
                }
            }
        }
        out
    }

    fn act(&mut self, action: Pending, ctx: &mut ToolCtx) {
        match action {
            Pending::Kill(pid) => {
                let name = self.name_of(pid);
                match terminate(pid) {
                    Ok(()) => {
                        self.suspended.remove(&pid);
                        ctx.toasts.success(format!("Ended {name} (PID {pid})"));
                    }
                    Err(e) => ctx.toasts.error(format!("Could not end {name}: {e}")),
                }
                self.force_refresh = true;
            }
            Pending::KillTree(pid) => {
                let name = self.name_of(pid);
                let mut targets = self.descendants(pid);
                targets.reverse();
                targets.push(pid);
                let mut ended = 0usize;
                let mut failed = 0usize;
                for target in &targets {
                    match terminate(*target) {
                        Ok(()) => {
                            ended += 1;
                            self.suspended.remove(target);
                        }
                        Err(_) => failed += 1,
                    }
                }
                if failed == 0 {
                    ctx.toasts.success(format!("Ended {name} and {} child processes", ended.saturating_sub(1)));
                } else {
                    ctx.toasts.warning(format!("Ended {ended} processes, {failed} could not be terminated"));
                }
                self.force_refresh = true;
            }
            Pending::Suspend(pid) => match set_suspended(pid, true) {
                Ok(count) => {
                    self.suspended.insert(pid);
                    ctx.toasts.success(format!("Suspended {count} threads of {}", self.name_of(pid)));
                }
                Err(e) => ctx.toasts.error(format!("Could not suspend the process: {e}")),
            },
            Pending::Resume(pid) => match set_suspended(pid, false) {
                Ok(count) => {
                    self.suspended.remove(&pid);
                    ctx.toasts.success(format!("Resumed {count} threads of {}", self.name_of(pid)));
                }
                Err(e) => ctx.toasts.error(format!("Could not resume the process: {e}")),
            },
            Pending::Priority(pid, class) => match set_priority(pid, class) {
                Ok(()) => {
                    self.priority_class = Some(class);
                    ctx.toasts.success("Priority class updated");
                }
                Err(e) => ctx.toasts.error(format!("Could not change the priority: {e}")),
            },
            Pending::Affinity(pid, mask) => match set_affinity(pid, mask) {
                Ok(()) => {
                    self.affinity_mask = mask;
                    ctx.toasts.success("CPU affinity updated");
                }
                Err(e) => ctx.toasts.error(format!("Could not change the CPU affinity: {e}")),
            },
        }
    }

    /// Indices into `snapshot.rows` plus the tree depth of every visible row.
    fn build_view(&self) -> Vec<(usize, usize)> {
        let query = self.search.trim().to_lowercase();
        let mut rows: Vec<(usize, &ProcRow)> = self
            .snapshot
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| match self.filter {
                Filter::All => true,
                Filter::User => !row.is_system,
                Filter::System => row.is_system,
            })
            .filter(|(_, row)| {
                if query.is_empty() {
                    return true;
                }
                row.name.to_lowercase().contains(&query)
                    || row.pid.to_string().contains(&query)
                    || row.exe.to_lowercase().contains(&query)
            })
            .collect();

        let state = self.sort;
        rows.sort_by(|(_, a), (_, b)| {
            let order = match state.key {
                SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortKey::Pid => a.pid.cmp(&b.pid),
                SortKey::Cpu => a.cpu.partial_cmp(&b.cpu).unwrap_or(Ordering::Equal),
                SortKey::Memory => a.memory.cmp(&b.memory),
                SortKey::Read => a.read_rate.partial_cmp(&b.read_rate).unwrap_or(Ordering::Equal),
                SortKey::Write => a.write_rate.partial_cmp(&b.write_rate).unwrap_or(Ordering::Equal),
                SortKey::Threads => a.threads.cmp(&b.threads),
                SortKey::Started => a.start_time.cmp(&b.start_time),
                SortKey::Status => a.status.cmp(&b.status),
            };
            if state.ascending {
                order
            } else {
                order.reverse()
            }
        });

        if !self.tree {
            return rows.iter().map(|(index, _)| (*index, 0usize)).collect();
        }

        let mut position_of: HashMap<u32, usize> = HashMap::with_capacity(rows.len());
        for (position, (_, row)) in rows.iter().enumerate() {
            position_of.insert(row.pid, position);
        }
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut roots: Vec<usize> = Vec::new();
        for (position, (_, row)) in rows.iter().enumerate() {
            match row.parent.and_then(|p| position_of.get(&p).copied()) {
                Some(parent) if parent != position => children.entry(parent).or_default().push(position),
                _ => roots.push(position),
            }
        }

        let mut out: Vec<(usize, usize)> = Vec::with_capacity(rows.len());
        let mut visited: HashSet<usize> = HashSet::with_capacity(rows.len());
        for root in roots {
            push_tree(root, 0, &children, &mut visited, &mut out);
        }
        for position in 0..rows.len() {
            if visited.insert(position) {
                out.push((position, 0));
            }
        }
        out.into_iter().map(|(position, depth)| (rows[position].0, depth)).collect()
    }

    // ------------------------------------------------------------- drawing

    fn header(&mut self, ui: &mut Ui) {
        let p = palette();
        let refresh_ms = self.refresh_ms;
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                stat(ui, "cpu", "CPU", &format!("{:.0}%", self.snapshot.cpu_total), p.accent);
                stat(
                    ui,
                    "memory-stick",
                    "Memory",
                    &if self.snapshot.mem_total > 0 {
                        format!(
                            "{} / {}",
                            format_bytes(self.snapshot.mem_used),
                            format_bytes(self.snapshot.mem_total)
                        )
                    } else {
                        "-".to_string()
                    },
                    p.success,
                );
                stat(ui, "boxes", "Processes", &self.snapshot.rows.len().to_string(), p.warning);
                stat(ui, "timer", "Refresh", &format!("{refresh_ms} ms"), p.muted);
            });
        });
    }

    fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui::search_field(ui, &mut self.search, "Search name, PID or path", 220.0);
            egui::ComboBox::from_id_salt("proc-filter")
                .selected_text(self.filter.label())
                .show_ui(ui, |ui| {
                    for filter in Filter::ALL {
                        ui.selectable_value(&mut self.filter, filter, filter.label());
                    }
                });
            ui.checkbox(&mut self.tree, "Tree view");
            if ui::secondary_button(ui, "Refresh").clicked() {
                self.force_refresh = true;
            }
            if self.job.is_running() {
                ui.label(RichText::new("Sampling...").color(palette().muted));
            }
        });
    }

    fn table(&mut self, ui: &mut Ui, width: f32, height: f32) {
        let cols = columns(width);
        let view = self.build_view();
        let rows = std::mem::take(&mut self.snapshot.rows);
        let mut sort = self.sort;
        let mut selected = self.selected;
        let table_width = width - 14.0;

        ui::card_flush(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                draw_header(ui, &cols, &mut sort);
            });
            ui.add_space(4.0);
            ui::soft_separator(ui);

            if view.is_empty() {
                ui::empty_state(ui, "search", "No processes", "Nothing matches the current search or filter.");
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("proc-rows")
                .max_height(height)
                .auto_shrink([false, false])
                .show_rows(ui, ROW_H, view.len(), |ui, range| {
                    for i in range {
                        let (row_index, depth) = view[i];
                        if let Some(row) = rows.get(row_index) {
                            let response = draw_row(ui, &cols, table_width, row, depth, selected == Some(row.pid));
                            if response.clicked() {
                                selected = Some(row.pid);
                            }
                            if response.double_clicked() {
                                selected = Some(row.pid);
                            }
                        }
                    }
                });
            ui.add_space(6.0);
        });

        self.snapshot.rows = rows;
        self.sort = sort;
        self.selected = selected;
    }

    fn details(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let row = self.selected.and_then(|pid| self.row_by_pid(pid).cloned());
        let Some(row) = row else {
            ui::card(ui, |ui| {
                if self.selected.is_some() {
                    ui::empty_state(
                        ui,
                        "activity",
                        "The process is no longer running",
                        "It exited since the last refresh. The selection is kept so you can pick another one.",
                    );
                } else {
                    ui::empty_state(
                        ui,
                        "list",
                        "No process selected",
                        "Pick a process in the table to see its details and actions.",
                    );
                }
            });
            return;
        };

        let pid = row.pid;
        let suspended = self.suspended.contains(&pid);
        let priority = self.priority_class;
        let affinity_mask = self.affinity_mask;
        let affinity_system = self.affinity_system;
        let affinity_error = self.affinity_error.clone();
        let core_count = affinity_system.count_ones().clamp(0, 64) as usize;

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                crate::icons::show(ui, "activity", 16.0, p.accent);
                ui.add_space(4.0);
                ui.label(RichText::new(&row.name).font(theme::font(14.0, "semibold")).color(p.text));
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    ui::badge(ui, if row.is_system { "System" } else { "User" }, if row.is_system { p.warning } else { p.success });
                });
            });
            if suspended {
                ui.label(RichText::new("This process is currently suspended.").color(p.warning));
            }
            ui.add_space(6.0);

            ui::kv_row(ui, "PID", &pid.to_string());
            ui::kv_row(ui, "Parent PID", &row.parent.map(|p| p.to_string()).unwrap_or_else(|| "-".to_string()));
            ui::kv_row(ui, "Started", &format_datetime(row.start_time));
            ui::kv_row(ui, "Uptime", &format_duration(row.run_time));
            ui::kv_row(ui, "Status", &row.status);
            ui::kv_row(ui, "Threads", &row.threads.to_string());
            ui::kv_row(ui, "Memory", &format_bytes(row.memory));
            ui::kv_row(ui, "Virtual memory", &format_bytes(row.virtual_memory));
            ui::kv_row(ui, "Read", &format_bytes(row.total_read));
            ui::kv_row(ui, "Written", &format_bytes(row.total_written));
            ui::kv_row(ui, "Disk rate", &format!("{} / {}", format_rate(row.read_rate), format_rate(row.write_rate)));

            ui.add_space(6.0);
            ui::section_label(ui, "Path");
            ui.label(
                RichText::new(if row.exe.is_empty() { "Unavailable" } else { row.exe.as_str() })
                    .font(theme::mono(11.0))
                    .color(p.muted),
            );
            ui::section_label(ui, "Command line");
            ui.label(
                RichText::new(if row.cmd.is_empty() { "Unavailable" } else { row.cmd.as_str() })
                    .font(theme::mono(11.0))
                    .color(p.muted),
            );
            ui::section_label(ui, "Working directory");
            ui.label(
                RichText::new(if row.cwd.is_empty() { "Unavailable" } else { row.cwd.as_str() })
                    .font(theme::mono(11.0))
                    .color(p.muted),
            );

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui::copy_button(ui, &row.exe).clicked() {
                    ctx.toasts.info("Path copied to the clipboard");
                }
                if ui::secondary_button(ui, "Open folder").clicked() {
                    match reveal_in_explorer(&row.exe) {
                        Ok(()) => {}
                        Err(e) => ctx.toasts.error(format!("Could not open the folder: {e}")),
                    }
                }
            });

            ui.add_space(8.0);
            ui::soft_separator(ui);
            ui::section_label(ui, "Actions");
            ui.horizontal_wrapped(|ui| {
                if ui::danger_button(ui, "End process").clicked() {
                    self.request(ctx, Pending::Kill(pid), &row.name);
                }
                if ui::danger_button(ui, "End tree").clicked() {
                    self.request(ctx, Pending::KillTree(pid), &row.name);
                }
                if suspended {
                    if ui::secondary_button(ui, "Resume").clicked() {
                        self.pending_action = Some(Pending::Resume(pid));
                    }
                } else if ui::secondary_button(ui, "Suspend").clicked() {
                    self.pending_action = Some(Pending::Suspend(pid));
                }
            });

            ui.add_space(6.0);
            ui::section_label(ui, "Priority class");
            egui::ComboBox::from_id_salt("proc-priority")
                .selected_text(priority_label(priority))
                .show_ui(ui, |ui| {
                    for (value, label) in PRIORITIES {
                        if ui.selectable_label(priority == Some(value), label).clicked() {
                            self.pending_action = Some(Pending::Priority(pid, value));
                        }
                    }
                });

            ui.add_space(6.0);
            ui::section_label(ui, "CPU affinity");
            if let Some(error) = &affinity_error {
                ui.label(RichText::new(error).color(p.danger));
            } else if core_count == 0 {
                ui.label(RichText::new("Affinity is not available for this process.").color(p.muted));
            } else {
                ui.horizontal_wrapped(|ui| {
                    for core in 0..core_count {
                        let mut on = (affinity_mask >> core) & 1 == 1;
                        if ui.checkbox(&mut on, format!("{core}")).changed() {
                            if on {
                                self.affinity_mask |= 1usize << core;
                            } else {
                                self.affinity_mask &= !(1usize << core);
                            }
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui::secondary_button(ui, "Select all").clicked() {
                        self.affinity_mask = affinity_system;
                    }
                    if ui::primary_button(ui, "Apply affinity").clicked() {
                        if self.affinity_mask == 0 {
                            ctx.toasts.warning("Select at least one core first");
                        } else {
                            self.pending_action = Some(Pending::Affinity(pid, self.affinity_mask));
                        }
                    }
                });
            }

            ui.add_space(8.0);
            ui::soft_separator(ui);
            ui::section_label(ui, "TCP connections");
            if let Some(error) = &self.tcp_error {
                ui.label(RichText::new(error).color(p.muted));
            } else if self.tcp_rows.is_empty() {
                ui.label(RichText::new("No TCP connections owned by this process.").color(p.muted));
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("proc-tcp")
                    .max_height(160.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for conn in &self.tcp_rows {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&conn.state).font(theme::font(11.0, "semibold")).color(p.accent));
                                ui.label(
                                    RichText::new(format!("{} -> {}", conn.local, conn.remote))
                                        .font(theme::mono(11.0))
                                        .color(p.muted),
                                );
                            });
                        }
                    });
            }
        });
    }

    fn request(&mut self, ctx: &ToolCtx, action: Pending, name: &str) {
        if ctx.config.confirm_destructive {
            let message = match action {
                Pending::KillTree(_) => format!(
                    "This terminates {name} and every child process it started. Unsaved work will be lost."
                ),
                _ => format!("This terminates {name}. Unsaved work will be lost."),
            };
            self.confirm = ui::Confirm::new("End process", &message).with_yes("End process");
            self.confirm.open = true;
            self.confirm_action = Some(action);
        } else {
            self.pending_action = Some(action);
        }
    }
}

impl Tool for ProcessManager {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "process-manager",
            "Process Manager",
            "Inspect, prioritise and end running processes",
            "activity",
            Tab::System,
        )
        .with_keywords(&["task", "kill", "cpu", "memory", "tasks"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        self.tick(ctx);

        self.header(ui);
        ui.add_space(8.0);
        self.controls(ui);
        ui.add_space(8.0);

        let width = ui.available_width();
        let height = ui.available_height().clamp(260.0, 640.0);
        if width >= 980.0 {
            let details_width = 330.0;
            let table_width = (width - details_width - 12.0).max(360.0);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(table_width);
                    self.table(ui, table_width, height);
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.set_width(details_width);
                    egui::ScrollArea::vertical()
                        .id_salt("proc-details")
                        .max_height(height + 40.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.details(ui, ctx));
                });
            });
        } else {
            self.table(ui, width, height.min(420.0));
            ui.add_space(10.0);
            egui::ScrollArea::vertical()
                .id_salt("proc-details-stacked")
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| self.details(ui, ctx));
        }

        // Confirmation dialog and queued actions.
        let mut action = self.pending_action.take();
        if let Some(pending) = self.confirm_action.take() {
            let mut confirmed = false;
            self.confirm.show(ctx.egui, || confirmed = true);
            if confirmed {
                action = Some(pending);
            }
        }
        if let Some(action) = action {
            self.act(action, ctx);
        }
    }
}

fn push_tree(
    index: usize,
    depth: usize,
    children: &HashMap<usize, Vec<usize>>,
    visited: &mut HashSet<usize>,
    out: &mut Vec<(usize, usize)>,
) {
    if !visited.insert(index) {
        return;
    }
    out.push((index, depth));
    if let Some(kids) = children.get(&index) {
        for kid in kids {
            push_tree(*kid, depth + 1, children, visited, out);
        }
    }
}

fn columns(width: f32) -> Vec<Col> {
    let show_disk = width >= 860.0;
    let show_threads = width >= 760.0;
    let show_status = width >= 1000.0;

    let mut fixed = 64.0 + 62.0 + 88.0 + 96.0;
    if show_disk {
        fixed += 168.0;
    }
    if show_threads {
        fixed += 58.0;
    }
    if show_status {
        fixed += 76.0;
    }
    let name = (width - fixed - 20.0).max(120.0);

    let mut cols = vec![
        Col { key: SortKey::Name, title: "Name", width: name, right: false },
        Col { key: SortKey::Pid, title: "PID", width: 64.0, right: true },
        Col { key: SortKey::Cpu, title: "CPU %", width: 62.0, right: true },
        Col { key: SortKey::Memory, title: "Memory", width: 88.0, right: true },
    ];
    if show_disk {
        cols.push(Col { key: SortKey::Read, title: "Disk read", width: 84.0, right: true });
        cols.push(Col { key: SortKey::Write, title: "Disk write", width: 84.0, right: true });
    }
    if show_threads {
        cols.push(Col { key: SortKey::Threads, title: "Threads", width: 58.0, right: true });
    }
    cols.push(Col { key: SortKey::Started, title: "Started", width: 96.0, right: true });
    if show_status {
        cols.push(Col { key: SortKey::Status, title: "Status", width: 76.0, right: false });
    }
    cols
}

fn draw_header(ui: &mut Ui, cols: &[Col], sort: &mut SortState) {
    let p = palette();
    let font = theme::font(11.0, "semibold");
    for col in cols {
        let (rect, response) = ui.allocate_exact_size(Vec2::new(col.width, 20.0), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let active = sort.key == col.key;
        let color = if active { p.text } else { p.muted };
        let galley = ui.painter().layout_no_wrap(col.title.to_uppercase(), font.clone(), color);
        let x = if col.right {
            rect.right() - galley.size().x - 6.0
        } else {
            rect.left() + 6.0
        };
        ui.painter()
            .galley(Pos2::new(x, rect.center().y - galley.size().y / 2.0), galley.clone(), color);
        if active {
            let icon = if sort.ascending { "arrow-up" } else { "arrow-down" };
            let icon_x = if col.right { rect.left() + 2.0 } else { rect.right() - 12.0 };
            crate::icons::paint_at(
                ui,
                Rect::from_min_size(Pos2::new(icon_x, rect.center().y - 5.0), Vec2::splat(10.0)),
                icon,
                p.accent,
            );
        }
        if response.clicked() {
            if sort.key == col.key {
                sort.ascending = !sort.ascending;
            } else {
                sort.key = col.key;
                sort.ascending = matches!(col.key, SortKey::Name | SortKey::Status | SortKey::Pid);
            }
        }
        response.on_hover_text("Click to sort by this column");
    }
}

fn draw_row(
    ui: &mut Ui,
    cols: &[Col],
    width: f32,
    row: &ProcRow,
    depth: usize,
    selected: bool,
) -> egui::Response {
    let p = palette();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter().rect_filled(rect, theme::rounding(4), p.accent_soft());
    } else if response.hovered() {
        ui.painter().rect_filled(rect, theme::rounding(4), p.card_hover);
    }

    let base = p.text;
    let mut x = rect.left();
    for col in cols {
        let cell = Rect::from_min_max(Pos2::new(x, rect.top()), Pos2::new(x + col.width, rect.bottom()));
        x += col.width;

        let (text, mono, color) = match col.key {
            SortKey::Name => (row.name.clone(), false, base),
            SortKey::Pid => (row.pid.to_string(), true, p.muted),
            SortKey::Cpu => (
                format!("{:.1}", row.cpu),
                true,
                if row.cpu >= 50.0 {
                    p.warning
                } else if row.cpu >= 15.0 {
                    p.text
                } else {
                    p.muted
                },
            ),
            SortKey::Memory => (format_bytes(row.memory), true, p.text),
            SortKey::Read => (format_rate(row.read_rate), true, p.muted),
            SortKey::Write => (format_rate(row.write_rate), true, p.muted),
            SortKey::Threads => (row.threads.to_string(), true, p.muted),
            SortKey::Started => (format_started(row.start_time), true, p.muted),
            SortKey::Status => (row.status.clone(), false, p.muted),
        };

        let font = if mono { theme::mono(11.5) } else { theme::font(12.0, "medium") };
        let indent = if col.key == SortKey::Name { depth as f32 * 14.0 } else { 0.0 };
        let max_chars = ((col.width - 12.0 - indent) / 6.4).max(4.0) as usize;
        let text = truncate_middle(&text, max_chars);
        let galley = ui.painter().layout_no_wrap(text, font, color);
        let text_x = if col.right {
            cell.right() - galley.size().x - 6.0
        } else {
            cell.left() + 6.0 + indent
        };
        ui.painter().galley(
            Pos2::new(text_x, cell.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    }

    response.on_hover_text(format!(
        "{}\n{}\nUptime: {}",
        row.name,
        if row.exe.is_empty() { "Path unavailable" } else { row.exe.as_str() },
        format_duration(row.run_time)
    ))
}

fn stat(ui: &mut Ui, icon: &str, label: &str, value: &str, color: Color32) {
    let p = palette();
    ui.horizontal(|ui| {
        crate::icons::show(ui, icon, 16.0, color);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            ui.label(RichText::new(label).font(theme::font(11.0, "medium")).color(p.muted));
            ui.label(RichText::new(value).font(theme::font(14.0, "semibold")).color(p.text));
        });
    });
    ui.add_space(14.0);
}

fn priority_label(class: Option<u32>) -> &'static str {
    match class {
        Some(value) => PRIORITIES
            .iter()
            .find(|(v, _)| *v == value)
            .map(|(_, label)| *label)
            .unwrap_or("Unknown"),
        None => "Unknown",
    }
}

fn format_datetime(secs: u64) -> String {
    if secs == 0 {
        return "Unavailable".to_string();
    }
    match chrono::Local.timestamp_opt(secs as i64, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => "Unavailable".to_string(),
    }
}

fn format_started(secs: u64) -> String {
    if secs == 0 {
        return "-".to_string();
    }
    match chrono::Local.timestamp_opt(secs as i64, 0).single() {
        Some(dt) => {
            if dt.date_naive() == chrono::Local::now().date_naive() {
                dt.format("%H:%M:%S").to_string()
            } else {
                dt.format("%m-%d %H:%M").to_string()
            }
        }
        None => "-".to_string(),
    }
}

fn reveal_in_explorer(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("the path is not available".to_string());
    }
    let target = std::path::Path::new(path);
    let dir = if target.is_dir() {
        target.to_path_buf()
    } else {
        target.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| target.to_path_buf())
    };
    open::that(dir).map_err(|e| e.to_string())
}

// --------------------------------------------------------------- platform

#[cfg(windows)]
fn thread_counts() -> HashMap<u32, u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    let mut map = HashMap::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Ok(snapshot) = snapshot else {
        return map;
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok();
    while more {
        map.insert(entry.th32ProcessID, entry.cntThreads);
        more = unsafe { Process32NextW(snapshot, &mut entry) }.is_ok();
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    map
}

#[cfg(not(windows))]
fn thread_counts() -> HashMap<u32, u32> {
    HashMap::new()
}

#[cfg(windows)]
fn terminate(pid: u32) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, FALSE};
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_ACCESS_RIGHTS, PROCESS_TERMINATE};

    let handle = unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(PROCESS_TERMINATE.0), FALSE, pid) };
    let handle = handle.map_err(|e| e.to_string())?;
    let result = unsafe { TerminateProcess(handle, 1) }.map_err(|e| e.to_string());
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

#[cfg(not(windows))]
fn terminate(pid: u32) -> Result<(), String> {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, false);
    match sys.process(sysinfo::Pid::from_u32(pid)) {
        Some(process) if process.kill() => Ok(()),
        Some(_) => Err("the process refused to terminate".to_string()),
        None => Err("the process is no longer running".to_string()),
    }
}

#[cfg(windows)]
fn get_priority(pid: u32) -> Option<u32> {
    use windows::Win32::Foundation::{CloseHandle, FALSE};
    use windows::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(PROCESS_QUERY_LIMITED_INFORMATION.0), FALSE, pid) };
    let handle = handle.ok()?;
    let class = unsafe { GetPriorityClass(handle) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if class == 0 {
        None
    } else {
        Some(class)
    }
}

#[cfg(not(windows))]
fn get_priority(_pid: u32) -> Option<u32> {
    None
}

#[cfg(windows)]
fn set_priority(pid: u32, class: u32) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, FALSE};
    use windows::Win32::System::Threading::{
        OpenProcess, SetPriorityClass, PROCESS_ACCESS_RIGHTS, PROCESS_CREATION_FLAGS, PROCESS_QUERY_INFORMATION,
        PROCESS_SET_INFORMATION,
    };

    let access = PROCESS_ACCESS_RIGHTS(PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_INFORMATION.0);
    let handle = unsafe { OpenProcess(access, FALSE, pid) }.map_err(|e| e.to_string())?;
    let result = unsafe { SetPriorityClass(handle, PROCESS_CREATION_FLAGS(class)) }.map_err(|e| e.to_string());
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

#[cfg(not(windows))]
fn set_priority(_pid: u32, _class: u32) -> Result<(), String> {
    Err("priority classes are only available on Windows".to_string())
}

#[cfg(windows)]
fn get_affinity(pid: u32) -> Result<(usize, usize), String> {
    use windows::Win32::Foundation::{CloseHandle, FALSE};
    use windows::Win32::System::Threading::{
        GetProcessAffinityMask, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_INFORMATION,
    };

    let handle =
        unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(PROCESS_QUERY_INFORMATION.0), FALSE, pid) }.map_err(|e| e.to_string())?;
    let mut process_mask: usize = 0;
    let mut system_mask: usize = 0;
    let result = unsafe { GetProcessAffinityMask(handle, &mut process_mask, &mut system_mask) }.map_err(|e| e.to_string());
    unsafe {
        let _ = CloseHandle(handle);
    }
    result.map(|_| (process_mask, system_mask))
}

#[cfg(not(windows))]
fn get_affinity(_pid: u32) -> Result<(usize, usize), String> {
    Err("CPU affinity is only available on Windows".to_string())
}

#[cfg(windows)]
fn set_affinity(pid: u32, mask: usize) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, FALSE};
    use windows::Win32::System::Threading::{
        OpenProcess, SetProcessAffinityMask, PROCESS_ACCESS_RIGHTS, PROCESS_SET_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(PROCESS_SET_INFORMATION.0), FALSE, pid) }
        .map_err(|e| e.to_string())?;
    let result = unsafe { SetProcessAffinityMask(handle, mask) }.map_err(|e| e.to_string());
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

#[cfg(not(windows))]
fn set_affinity(_pid: u32, _mask: usize) -> Result<(), String> {
    Err("CPU affinity is only available on Windows".to_string())
}

/// Suspend or resume every thread of a process.
#[cfg(windows)]
fn set_suspended(pid: u32, suspend: bool) -> Result<usize, String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, FALSE};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, THREADENTRY32, TH32CS_SNAPTHREAD,
    };
    use windows::Win32::System::Threading::{
        OpenThread, ResumeThread, SuspendThread, THREAD_ACCESS_RIGHTS, THREAD_SUSPEND_RESUME,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }.map_err(|e| e.to_string())?;
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut touched = 0usize;
    let mut more = unsafe { Thread32First(snapshot, &mut entry) }.is_ok();
    while more {
        if entry.th32OwnerProcessID == pid {
            if let Ok(thread) = unsafe { OpenThread(THREAD_ACCESS_RIGHTS(THREAD_SUSPEND_RESUME.0), FALSE, entry.th32ThreadID) } {
                let handle: HANDLE = thread;
                if suspend {
                    unsafe { SuspendThread(handle) };
                } else {
                    unsafe { ResumeThread(handle) };
                }
                touched += 1;
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
        }
        more = unsafe { Thread32Next(snapshot, &mut entry) }.is_ok();
    }
    unsafe {
        let _ = CloseHandle(snapshot);
    }
    if touched == 0 {
        return Err("no accessible threads were found".to_string());
    }
    Ok(touched)
}

#[cfg(not(windows))]
fn set_suspended(_pid: u32, _suspend: bool) -> Result<usize, String> {
    Err("suspending processes is only available on Windows".to_string())
}

#[cfg(windows)]
fn tcp_connections(pid: u32) -> Result<Vec<TcpConn>, String> {
    use std::net::{Ipv4Addr, Ipv6Addr};
    use windows::Win32::Foundation::FALSE;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    fn state_name(state: u32) -> &'static str {
        match state {
            1 => "Closed",
            2 => "Listen",
            3 => "SynSent",
            4 => "SynReceived",
            5 => "Established",
            6 => "FinWait1",
            7 => "FinWait2",
            8 => "CloseWait",
            9 => "Closing",
            10 => "LastAck",
            11 => "TimeWait",
            12 => "DeleteTCB",
            _ => "Unknown",
        }
    }

    let mut out = Vec::new();
    for (family, is_v6) in [(AF_INET.0 as u32, false), (AF_INET6.0 as u32, true)] {
        let mut size: u32 = 0;
        let _ = unsafe { GetExtendedTcpTable(None, &mut size, FALSE, family, TCP_TABLE_OWNER_PID_ALL, 0) };
        if size == 0 {
            continue;
        }
        let words = (size as usize / 4) + 16;
        let mut buffer: Vec<u32> = vec![0; words];
        let mut bytes = (words * 4) as u32;
        let code = unsafe {
            GetExtendedTcpTable(
                Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bytes,
                FALSE,
                family,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if code != 0 {
            continue;
        }
        let row_words = if is_v6 { 14 } else { 6 };
        let count = (buffer[0] as usize).min((words - 1) / row_words);
        let base = buffer.as_ptr();
        if !is_v6 {
            let rows = unsafe { std::slice::from_raw_parts(base.add(1) as *const MIB_TCPROW_OWNER_PID, count) };
            for row in rows {
                if row.dwOwningPid != pid {
                    continue;
                }
                out.push(TcpConn {
                    local: format!(
                        "{}:{}",
                        Ipv4Addr::from(u32::from_be(row.dwLocalAddr)),
                        u16::from_be(row.dwLocalPort as u16)
                    ),
                    remote: format!(
                        "{}:{}",
                        Ipv4Addr::from(u32::from_be(row.dwRemoteAddr)),
                        u16::from_be(row.dwRemotePort as u16)
                    ),
                    state: state_name(row.dwState).to_string(),
                });
            }
        } else {
            let rows = unsafe { std::slice::from_raw_parts(base.add(1) as *const MIB_TCP6ROW_OWNER_PID, count) };
            for row in rows {
                if row.dwOwningPid != pid {
                    continue;
                }
                out.push(TcpConn {
                    local: format!(
                        "[{}]:{}",
                        Ipv6Addr::from(row.ucLocalAddr),
                        u16::from_be(row.dwLocalPort as u16)
                    ),
                    remote: format!(
                        "[{}]:{}",
                        Ipv6Addr::from(row.ucRemoteAddr),
                        u16::from_be(row.dwRemotePort as u16)
                    ),
                    state: state_name(row.dwState).to_string(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.state.cmp(&b.state).then_with(|| a.local.cmp(&b.local)));
    Ok(out)
}

#[cfg(not(windows))]
fn tcp_connections(_pid: u32) -> Result<Vec<TcpConn>, String> {
    Err("The TCP connection table is only available on Windows.".to_string())
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ProcessManager::default()));
}
