//! Service Manager tool.
//!
//! Enumerates the Windows services through `EnumServicesStatusExW`, reads the
//! start type, binary path and description of every service and allows
//! starting, stopping, restarting and changing the start type. Changing a
//! service requires administrator rights; failures are reported with a clear
//! message instead of failing silently.

use egui::{Color32, Layout, Pos2, Rect, RichText, Sense, Ui, Vec2};
use std::time::{Duration, Instant};

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;
use crate::util::truncate_middle;

const ROW_H: f32 = 22.0;
const AUTO_REFRESH: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ServiceState {
    Stopped,
    StartPending,
    StopPending,
    Running,
    ContinuePending,
    PausePending,
    Paused,
    Unknown,
}

impl ServiceState {
    fn label(self) -> &'static str {
        match self {
            ServiceState::Stopped => "Stopped",
            ServiceState::StartPending => "Starting",
            ServiceState::StopPending => "Stopping",
            ServiceState::Running => "Running",
            ServiceState::ContinuePending => "Resuming",
            ServiceState::PausePending => "Pausing",
            ServiceState::Paused => "Paused",
            ServiceState::Unknown => "Unknown",
        }
    }

    fn from_raw(value: u32) -> Self {
        match value {
            1 => ServiceState::Stopped,
            2 => ServiceState::StartPending,
            3 => ServiceState::StopPending,
            4 => ServiceState::Running,
            5 => ServiceState::ContinuePending,
            6 => ServiceState::PausePending,
            7 => ServiceState::Paused,
            _ => ServiceState::Unknown,
        }
    }

    fn is_running(self) -> bool {
        matches!(self, ServiceState::Running | ServiceState::StartPending | ServiceState::ContinuePending)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StartType {
    Boot,
    System,
    Automatic,
    Manual,
    Disabled,
    Unknown,
}

impl StartType {
    fn label(self) -> &'static str {
        match self {
            StartType::Boot => "Boot",
            StartType::System => "System",
            StartType::Automatic => "Automatic",
            StartType::Manual => "Manual",
            StartType::Disabled => "Disabled",
            StartType::Unknown => "Unknown",
        }
    }

    fn from_raw(value: u32) -> Self {
        match value {
            0 => StartType::Boot,
            1 => StartType::System,
            2 => StartType::Automatic,
            3 => StartType::Manual,
            4 => StartType::Disabled,
            _ => StartType::Unknown,
        }
    }

    fn to_raw(self) -> Option<u32> {
        match self {
            StartType::Automatic => Some(2),
            StartType::Manual => Some(3),
            StartType::Disabled => Some(4),
            _ => None,
        }
    }
}

#[derive(Clone, Default)]
struct ServiceRow {
    name: String,
    display_name: String,
    state: ServiceState,
    start_type: StartType,
    pid: u32,
    binary_path: String,
    description: String,
}

impl Default for ServiceState {
    fn default() -> Self {
        ServiceState::Unknown
    }
}

impl Default for StartType {
    fn default() -> Self {
        StartType::Unknown
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StateFilter {
    All,
    Running,
    Stopped,
    Paused,
}

impl StateFilter {
    const ALL: [StateFilter; 4] = [StateFilter::All, StateFilter::Running, StateFilter::Stopped, StateFilter::Paused];

    fn label(self) -> &'static str {
        match self {
            StateFilter::All => "All states",
            StateFilter::Running => "Running",
            StateFilter::Stopped => "Stopped",
            StateFilter::Paused => "Paused",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Display,
    State,
    StartType,
    Pid,
}

#[derive(Clone, Copy)]
enum Action {
    Start,
    Stop,
    Restart,
    SetStartType(StartType),
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Action::Start => "start",
            Action::Stop => "stop",
            Action::Restart => "restart",
            Action::SetStartType(_) => "reconfigure",
        }
    }
}

struct ActionOutcome {
    ok: bool,
    message: String,
}

struct Enumeration {
    rows: Vec<ServiceRow>,
    note: Option<String>,
}

struct Col {
    key: SortKey,
    title: &'static str,
    width: f32,
    right: bool,
}

pub struct ServiceManager {
    job: Job<Enumeration>,
    action_job: Job<ActionOutcome>,
    rows: Vec<ServiceRow>,
    note: Option<String>,
    loaded: bool,
    last_refresh: Instant,
    auto_refresh: bool,

    search: String,
    filter: StateFilter,
    sort_key: SortKey,
    sort_ascending: bool,
    selected: Option<String>,
    status: Option<(bool, String)>,
}

impl Default for ServiceManager {
    fn default() -> Self {
        Self {
            job: Job::default(),
            action_job: Job::default(),
            rows: Vec::new(),
            note: None,
            loaded: false,
            last_refresh: Instant::now(),
            auto_refresh: false,
            search: String::new(),
            filter: StateFilter::All,
            sort_key: SortKey::Name,
            sort_ascending: true,
            selected: None,
            status: None,
        }
    }
}

impl ServiceManager {
    fn refresh(&mut self, ctx: &ToolCtx) {
        if !self.job.is_running() {
            self.last_refresh = Instant::now();
            self.job = Job::spawn(ctx.egui, enumerate);
        }
    }

    fn run_action(&mut self, name: String, action: Action, ctx: &ToolCtx) {
        if self.action_job.is_running() {
            return;
        }
        self.status = None;
        self.action_job = Job::spawn(ctx.egui, move || {
            let result = match action {
                Action::Start => start_service(&name),
                Action::Stop => stop_service(&name),
                Action::Restart => restart_service(&name),
                Action::SetStartType(start) => match start.to_raw() {
                    Some(raw) => change_start_type(&name, raw),
                    None => Err("This start type cannot be applied".to_string()),
                },
            };
            match result {
                Ok(()) => ActionOutcome {
                    ok: true,
                    message: format!("{} succeeded for {name}", action.label()),
                },
                Err(e) => ActionOutcome { ok: false, message: e },
            }
        });
    }

    fn visible(&self) -> Vec<usize> {
        let query = self.search.trim().to_lowercase();
        let mut rows: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| match self.filter {
                StateFilter::All => true,
                StateFilter::Running => row.state.is_running(),
                StateFilter::Stopped => row.state == ServiceState::Stopped,
                StateFilter::Paused => row.state == ServiceState::Paused,
            })
            .filter(|(_, row)| {
                query.is_empty()
                    || row.name.to_lowercase().contains(&query)
                    || row.display_name.to_lowercase().contains(&query)
                    || row.description.to_lowercase().contains(&query)
            })
            .map(|(index, _)| index)
            .collect();

        let key = self.sort_key;
        let ascending = self.sort_ascending;
        rows.sort_by(|a, b| {
            let left = &self.rows[*a];
            let right = &self.rows[*b];
            let order = match key {
                SortKey::Name => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
                SortKey::Display => left.display_name.to_lowercase().cmp(&right.display_name.to_lowercase()),
                SortKey::State => left.state.label().cmp(right.state.label()),
                SortKey::StartType => left.start_type.label().cmp(right.start_type.label()),
                SortKey::Pid => left.pid.cmp(&right.pid),
            };
            if ascending {
                order
            } else {
                order.reverse()
            }
        });
        rows
    }

    fn selected_row(&self) -> Option<ServiceRow> {
        let name = self.selected.as_ref()?;
        self.rows.iter().find(|r| &r.name == name).cloned()
    }
    fn details(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        let Some(row) = self.selected_row() else {
            ui::card(ui, |ui| {
                ui::empty_state(
                    ui,
                    "server-cog",
                    "No service selected",
                    "Pick a service in the table to see its details and actions.",
                );
            });
            return;
        };

        let name = row.name.clone();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                crate::icons::show(ui, "server", 16.0, p.accent);
                ui.add_space(4.0);
                ui.label(RichText::new(&row.display_name).font(theme::font(14.0, "semibold")).color(p.text));
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    ui::badge(ui, row.state.label(), state_color(row.state, p));
                });
            });
            ui.add_space(6.0);
            ui::kv_row(ui, "Service name", &row.name);
            ui::kv_row(ui, "State", row.state.label());
            ui::kv_row(ui, "Start type", row.start_type.label());
            ui::kv_row(ui, "Process ID", &if row.pid == 0 { "-".to_string() } else { row.pid.to_string() });

            if !row.description.is_empty() {
                ui.add_space(6.0);
                ui::section_label(ui, "Description");
                ui.label(RichText::new(&row.description).color(p.muted));
            }
            if !row.binary_path.is_empty() {
                ui.add_space(6.0);
                ui::section_label(ui, "Binary path");
                ui.label(RichText::new(&row.binary_path).font(theme::mono(11.0)).color(p.muted));
            }

            ui.add_space(8.0);
            ui::soft_separator(ui);
            ui::section_label(ui, "Actions");
            ui.horizontal_wrapped(|ui| {
                if ui::primary_button(ui, "Start").clicked() {
                    self.run_action(name.clone(), Action::Start, ctx);
                }
                if ui::secondary_button(ui, "Stop").clicked() {
                    self.run_action(name.clone(), Action::Stop, ctx);
                }
                if ui::secondary_button(ui, "Restart").clicked() {
                    self.run_action(name.clone(), Action::Restart, ctx);
                }
            });
            ui.add_space(6.0);
            ui::section_label(ui, "Start type");
            ui.horizontal_wrapped(|ui| {
                for start in [StartType::Automatic, StartType::Manual, StartType::Disabled] {
                    let active = row.start_type == start;
                    let label = start.label();
                    if ui.selectable_label(active, label).clicked() && !active {
                        self.run_action(name.clone(), Action::SetStartType(start), ctx);
                    }
                }
            });
        });
    }
}

impl Tool for ServiceManager {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "service-manager",
            "Service Manager",
            "Start, stop and configure Windows services",
            "server",
            Tab::System,
        )
        .with_keywords(&["services", "windows services", "daemon"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if !self.loaded {
            self.loaded = true;
            self.refresh(ctx);
        }
        if self.auto_refresh && self.last_refresh.elapsed() >= AUTO_REFRESH {
            self.refresh(ctx);
        }
        if let Some(result) = self.job.poll() {
            self.rows = result.rows;
            self.note = result.note;
        }
        if let Some(outcome) = self.action_job.poll() {
            self.status = Some((outcome.ok, outcome.message.clone()));
            if outcome.ok {
                ctx.toasts.success(outcome.message);
            } else {
                ctx.toasts.error(outcome.message);
            }
            self.refresh(ctx);
        }

        let p = palette();
        let width = ui.available_width();

        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui::search_field(ui, &mut self.search, "Search services", 220.0);
                egui::ComboBox::from_id_salt("svc-filter")
                    .selected_text(self.filter.label())
                    .show_ui(ui, |ui| {
                        for filter in StateFilter::ALL {
                            ui.selectable_value(&mut self.filter, filter, filter.label());
                        }
                    });
                ui.checkbox(&mut self.auto_refresh, "Auto refresh");
                if ui::secondary_button(ui, "Refresh").clicked() {
                    self.refresh(ctx);
                }
                if self.job.is_running() {
                    ui.label(RichText::new("Enumerating...").color(p.muted));
                }
                if self.action_job.is_running() {
                    ui.label(RichText::new("Working...").color(p.accent));
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("{} services", self.rows.len()))
                    .font(theme::font(12.0, "medium"))
                    .color(p.muted),
            );
            if !is_admin() {
                ui.label(
                    RichText::new("ToolJar is not running as administrator, so services cannot be changed.")
                        .color(p.warning),
                );
            }
            if let Some(note) = &self.note {
                ui.label(RichText::new(note).color(p.muted));
            }
            if let Some((ok, message)) = &self.status {
                ui.label(RichText::new(message).color(if *ok { p.success } else { p.danger }));
            }
        });
        ui.add_space(8.0);

        let visible = self.visible();
        let cols = columns(width);
        let table_width = width - 14.0;
        let mut sort_key = self.sort_key;
        let mut sort_ascending = self.sort_ascending;
        let mut selected = self.selected.clone();
        let rows = std::mem::take(&mut self.rows);

        ui::card_flush(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for col in &cols {
                    let (rect, response) = ui.allocate_exact_size(Vec2::new(col.width, 20.0), Sense::click());
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let active = sort_key == col.key;
                    let color = if active { p.text } else { p.muted };
                    let galley = ui
                        .painter()
                        .layout_no_wrap(col.title.to_uppercase(), theme::font(11.0, "semibold"), color);
                    let x = if col.right {
                        rect.right() - galley.size().x - 6.0
                    } else {
                        rect.left() + 6.0
                    };
                    ui.painter()
                        .galley(Pos2::new(x, rect.center().y - galley.size().y / 2.0), galley, color);
                    if response.clicked() {
                        if sort_key == col.key {
                            sort_ascending = !sort_ascending;
                        } else {
                            sort_key = col.key;
                            sort_ascending = true;
                        }
                    }
                }
            });
            ui.add_space(4.0);
            ui::soft_separator(ui);

            if visible.is_empty() {
                ui::empty_state(
                    ui,
                    "server",
                    "No services",
                    "Nothing matches the current search, or this platform has no services.",
                );
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("svc-rows")
                .max_height(ui.available_height().clamp(240.0, 520.0))
                .auto_shrink([false, false])
                .show_rows(ui, ROW_H, visible.len(), |ui, range| {
                    for i in range {
                        let Some(row) = rows.get(visible[i]) else {
                            continue;
                        };
                        let is_selected = selected.as_deref() == Some(row.name.as_str());
                        let (rect, response) = ui.allocate_exact_size(Vec2::new(table_width, ROW_H), Sense::click());
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        if is_selected {
                            ui.painter().rect_filled(rect, theme::rounding(4), p.accent_soft());
                        } else if response.hovered() {
                            ui.painter().rect_filled(rect, theme::rounding(4), p.card_hover);
                        }
                        if response.clicked() {
                            selected = Some(row.name.clone());
                        }

                        let mut x = rect.left();
                        for col in &cols {
                            let cell = Rect::from_min_max(
                                Pos2::new(x, rect.top()),
                                Pos2::new(x + col.width, rect.bottom()),
                            );
                            x += col.width;
                            let (text, color) = match col.key {
                                SortKey::Name => (row.name.clone(), p.text),
                                SortKey::Display => (row.display_name.clone(), p.muted),
                                SortKey::State => (row.state.label().to_string(), state_color(row.state, p)),
                                SortKey::StartType => (row.start_type.label().to_string(), p.muted),
                                SortKey::Pid => (
                                    if row.pid == 0 { "-".to_string() } else { row.pid.to_string() },
                                    p.muted,
                                ),
                            };
                            let max_chars = ((col.width - 12.0) / 6.4).max(4.0) as usize;
                            let galley = ui.painter().layout_no_wrap(
                                truncate_middle(&text, max_chars),
                                theme::font(12.0, "medium"),
                                color,
                            );
                            let text_x = if col.right {
                                cell.right() - galley.size().x - 6.0
                            } else {
                                cell.left() + 6.0
                            };
                            ui.painter().galley(
                                Pos2::new(text_x, cell.center().y - galley.size().y / 2.0),
                                galley,
                                color,
                            );
                        }
                        response.on_hover_text(format!(
                            "{}\n{}\n{}",
                            row.name,
                            if row.binary_path.is_empty() { "No binary path" } else { &row.binary_path },
                            if row.description.is_empty() { "No description" } else { &row.description }
                        ));
                    }
                });
            ui.add_space(6.0);
        });

        self.rows = rows;
        self.sort_key = sort_key;
        self.sort_ascending = sort_ascending;
        self.selected = selected;

        ui.add_space(10.0);
        self.details(ui, ctx);

        if self.auto_refresh || self.action_job.is_running() || self.job.is_running() {
            ctx.egui.request_repaint_after(Duration::from_millis(500));
        }
    }

}

fn state_color(state: ServiceState, p: crate::theme::Palette) -> Color32 {
    match state {
        ServiceState::Running => p.success,
        ServiceState::Stopped => p.muted,
        ServiceState::Paused => p.warning,
        ServiceState::StartPending
        | ServiceState::StopPending
        | ServiceState::ContinuePending
        | ServiceState::PausePending => p.accent,
        ServiceState::Unknown => p.faint,
    }
}

fn columns(width: f32) -> Vec<Col> {
    let show_pid = width >= 640.0;
    let show_start = width >= 560.0;
    let fixed = 96.0 + if show_pid { 74.0 } else { 0.0 } + if show_start { 104.0 } else { 0.0 };
    let flexible = (width - fixed - 24.0).max(180.0);
    let mut cols = vec![Col {
        key: SortKey::Name,
        title: "Name",
        width: flexible * 0.45,
        right: false,
    }];
    cols.push(Col {
        key: SortKey::Display,
        title: "Display name",
        width: flexible * 0.55,
        right: false,
    });
    cols.push(Col { key: SortKey::State, title: "State", width: 96.0, right: false });
    if show_start {
        cols.push(Col { key: SortKey::StartType, title: "Start type", width: 104.0, right: false });
    }
    if show_pid {
        cols.push(Col { key: SortKey::Pid, title: "PID", width: 74.0, right: true });
    }
    cols
}

// ------------------------------------------------------------ enumeration

fn enumerate() -> Enumeration {
    match enumerate_native() {
        Ok(rows) if !rows.is_empty() => Enumeration { rows, note: None },
        Ok(_) => {
            let rows = enumerate_with_sc();
            Enumeration {
                note: Some("The service control manager returned nothing; using sc.exe as a fallback.".to_string()),
                rows,
            }
        }
        Err(e) => {
            let rows = enumerate_with_sc();
            Enumeration {
                note: Some(format!("{e} Falling back to sc.exe.")),
                rows,
            }
        }
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe fn pwstr_to_string(value: windows::core::PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    String::from_utf16_lossy(value.as_wide())
}

#[cfg(windows)]
fn enumerate_native() -> Result<Vec<ServiceRow>, String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{
        CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QueryServiceConfig2W,
        QueryServiceConfigW, ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO,
        SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE, SERVICE_CONFIG_DESCRIPTION, SERVICE_QUERY_CONFIG,
        SERVICE_STATE_ALL, SERVICE_WIN32,
    };

    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE)
            .map_err(|e| format!("Could not open the service control manager: {e}"))?;

        let mut bytes_needed: u32 = 0;
        let mut returned: u32 = 0;
        let mut resume: u32 = 0;
        let _ = EnumServicesStatusExW(
            manager,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            None,
            &mut bytes_needed,
            &mut returned,
            Some(&mut resume),
            PCWSTR::null(),
        );
        if bytes_needed == 0 {
            let _ = CloseServiceHandle(manager);
            return Ok(Vec::new());
        }

        let words = (bytes_needed as usize / 8) + 16;
        let mut buffer: Vec<u64> = vec![0; words];
        let bytes = (words * 8) as u32;
        let slice = std::slice::from_raw_parts_mut(buffer.as_mut_ptr() as *mut u8, words * 8);
        let mut bytes_needed = bytes;
        resume = 0;
        EnumServicesStatusExW(
            manager,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            Some(slice),
            &mut bytes_needed,
            &mut returned,
            Some(&mut resume),
            PCWSTR::null(),
        )
        .map_err(|e| {
            let _ = CloseServiceHandle(manager);
            format!("Could not enumerate the services: {e}")
        })?;

        let entry_size = std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
        let count = (returned as usize).min(words * 8 / entry_size.max(1));
        let entries = std::slice::from_raw_parts(buffer.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count);
        let mut rows = Vec::with_capacity(entries.len());
        for entry in entries {
            let name = pwstr_to_string(entry.lpServiceName);
            let display_name = pwstr_to_string(entry.lpDisplayName);
            let mut row = ServiceRow {
                name,
                display_name,
                state: ServiceState::from_raw(entry.ServiceStatusProcess.dwCurrentState.0),
                start_type: StartType::Unknown,
                pid: entry.ServiceStatusProcess.dwProcessId,
                binary_path: String::new(),
                description: String::new(),
            };

            if let Ok(service) = OpenServiceW(manager, PCWSTR::from_raw(entry.lpServiceName.0), SERVICE_QUERY_CONFIG) {
                let mut needed: u32 = 0;
                let _ = QueryServiceConfigW(service, None, 0, &mut needed);
                if needed > 0 {
                    let config_words = (needed as usize / 8) + 8;
                    let mut config_buffer: Vec<u64> = vec![0; config_words];
                    let mut needed = (config_words * 8) as u32;
                    if QueryServiceConfigW(
                        service,
                        Some(config_buffer.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
                        (config_words * 8) as u32,
                        &mut needed,
                    )
                    .is_ok()
                    {
                        let config = &*(config_buffer.as_ptr() as *const QUERY_SERVICE_CONFIGW);
                        row.start_type = StartType::from_raw(config.dwStartType.0);
                        row.binary_path = pwstr_to_string(config.lpBinaryPathName);
                    }
                }

                let mut needed: u32 = 0;
                let _ = QueryServiceConfig2W(service, SERVICE_CONFIG_DESCRIPTION, None, &mut needed);
                if needed > 0 {
                    let description_words = (needed as usize / 8) + 8;
                    let mut description_buffer: Vec<u64> = vec![0; description_words];
                    let description_slice = std::slice::from_raw_parts_mut(
                        description_buffer.as_mut_ptr() as *mut u8,
                        description_words * 8,
                    );
                    let mut needed = (description_words * 8) as u32;
                    if QueryServiceConfig2W(service, SERVICE_CONFIG_DESCRIPTION, Some(description_slice), &mut needed)
                        .is_ok()
                    {
                        let description = &*(description_buffer.as_ptr() as *const windows::Win32::System::Services::SERVICE_DESCRIPTIONW);
                        row.description = pwstr_to_string(description.lpDescription);
                    }
                }

                let _ = CloseServiceHandle(service);
            }

            rows.push(row);
        }

        let _ = CloseServiceHandle(manager);
        Ok(rows)
    }
}

#[cfg(not(windows))]
fn enumerate_native() -> Result<Vec<ServiceRow>, String> {
    Err("The Windows service control manager is not available on this platform.".to_string())
}

/// Fallback that parses `sc query state= all`, useful when the API call fails.
fn enumerate_with_sc() -> Vec<ServiceRow> {
    let Ok(output) = std::process::Command::new("sc").args(["query", "state=", "all"]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let mut rows = Vec::new();
    let mut current = ServiceRow::default();
    let mut has_name = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("SERVICE_NAME:") {
            if has_name {
                rows.push(std::mem::take(&mut current));
            }
            current = ServiceRow::default();
            current.name = value.trim().to_string();
            has_name = true;
        } else if let Some(value) = trimmed.strip_prefix("DISPLAY_NAME:") {
            current.display_name = value.trim().to_string();
        } else if let Some(value) = trimmed.strip_prefix("STATE") {
            let value = value.trim_start_matches(':').trim();
            if let Some(number) = value.split_whitespace().next().and_then(|v| v.parse::<u32>().ok()) {
                current.state = ServiceState::from_raw(number);
            }
        } else if let Some(value) = trimmed.strip_prefix("PID") {
            let value = value.trim_start_matches(':').trim();
            current.pid = value.parse::<u32>().unwrap_or(0);
        }
    }
    if has_name {
        rows.push(current);
    }
    rows
}

// ---------------------------------------------------------------- actions

#[cfg(windows)]
fn friendly(context: &str, error: windows::core::Error) -> String {
    if (error.code().0 as u32) == 0x8007_0005 {
        format!("{context}: access denied. Run ToolJar as administrator to change services.")
    } else {
        format!("{context}: {error}")
    }
}

#[cfg(windows)]
fn open_service(name: &str, access: u32) -> Result<windows::Win32::System::Services::SC_HANDLE, String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT};

    unsafe {
        let manager = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
            .map_err(|e| friendly("Could not open the service control manager", e))?;
        let name_wide = wide(name);
        let service = OpenServiceW(manager, PCWSTR::from_raw(name_wide.as_ptr()), access)
            .map_err(|e| friendly(&format!("Could not open {name}"), e));
        let _ = CloseServiceHandle(manager);
        service
    }
}

#[cfg(windows)]
fn start_service(name: &str) -> Result<(), String> {
    use windows::Win32::System::Services::{CloseServiceHandle, StartServiceW, SERVICE_START};

    let service = open_service(name, SERVICE_START)?;
    let result = unsafe { StartServiceW(service, None) }.map_err(|e| friendly(&format!("Could not start {name}"), e));
    unsafe {
        let _ = CloseServiceHandle(service);
    }
    result
}

#[cfg(not(windows))]
fn start_service(name: &str) -> Result<(), String> {
    Err(format!("Services can only be started on Windows ({name})"))
}

#[cfg(windows)]
fn stop_service(name: &str) -> Result<(), String> {
    use windows::Win32::System::Services::{CloseServiceHandle, ControlService, SERVICE_CONTROL_STOP, SERVICE_STATUS, SERVICE_STOP};

    let service = open_service(name, SERVICE_STOP)?;
    let mut status = SERVICE_STATUS::default();
    let result = unsafe { ControlService(service, SERVICE_CONTROL_STOP, &mut status) }
        .map_err(|e| friendly(&format!("Could not stop {name}"), e));
    unsafe {
        let _ = CloseServiceHandle(service);
    }
    result
}

#[cfg(not(windows))]
fn stop_service(name: &str) -> Result<(), String> {
    Err(format!("Services can only be stopped on Windows ({name})"))
}

fn restart_service(name: &str) -> Result<(), String> {
    stop_service(name)?;
    std::thread::sleep(Duration::from_millis(1500));
    start_service(name)
}

#[cfg(windows)]
fn change_start_type(name: &str, start_type: u32) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{
        ChangeServiceConfigW, CloseServiceHandle, ENUM_SERVICE_TYPE, SERVICE_CHANGE_CONFIG, SERVICE_ERROR,
        SERVICE_NO_CHANGE, SERVICE_START_TYPE,
    };

    let service = open_service(name, SERVICE_CHANGE_CONFIG)?;
    let result = unsafe {
        ChangeServiceConfigW(
            service,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_START_TYPE(start_type),
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
    .map_err(|e| friendly(&format!("Could not change the start type of {name}"), e));
    unsafe {
        let _ = CloseServiceHandle(service);
    }
    result
}

#[cfg(not(windows))]
fn change_start_type(name: &str, _start_type: u32) -> Result<(), String> {
    Err(format!("Services can only be configured on Windows ({name})"))
}

#[cfg(windows)]
fn is_admin() -> bool {
    unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
}

#[cfg(not(windows))]
fn is_admin() -> bool {
    false
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ServiceManager::default()));
}
