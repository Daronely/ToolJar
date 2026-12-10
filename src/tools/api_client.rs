//! API Client tool.
//!
//! Builds an HTTP request from a method, a URL, query parameter rows, header
//! rows and a body, sends it on a background thread with ureq and shows the
//! status, the elapsed time, the response headers and the body. Previous
//! requests are kept in a history that can be reloaded.

use egui::{RichText, Ui};
use std::time::{Duration, Instant};

use crate::registry::Registry;
use crate::theme;
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

/// Response bodies larger than this are shortened for display.
const BODY_VIEW_LIMIT: usize = 400_000;
/// Entries kept in the request history.
const MAX_HISTORY: usize = 40;

const QUERY_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl Default for Method {
    fn default() -> Self {
        Method::Get
    }
}

impl Method {
    const ALL: [Method; 7] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
    ];

    fn name(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
        }
    }

    fn sends_body(self) -> bool {
        matches!(
            self,
            Method::Post | Method::Put | Method::Patch | Method::Delete
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BodyKind {
    None,
    Json,
    Form,
    Text,
}

impl Default for BodyKind {
    fn default() -> Self {
        BodyKind::None
    }
}

impl BodyKind {
    const ALL: [BodyKind; 4] = [
        BodyKind::None,
        BodyKind::Json,
        BodyKind::Form,
        BodyKind::Text,
    ];

    fn label(self) -> &'static str {
        match self {
            BodyKind::None => "No body",
            BodyKind::Json => "JSON",
            BodyKind::Form => "Form",
            BodyKind::Text => "Plain text",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            BodyKind::None => "",
            BodyKind::Json => "application/json",
            BodyKind::Form => "application/x-www-form-urlencoded",
            BodyKind::Text => "text/plain; charset=utf-8",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pane {
    Pretty,
    Raw,
    Headers,
}

impl Default for Pane {
    fn default() -> Self {
        Pane::Pretty
    }
}

#[derive(Clone, Default)]
struct Row {
    enabled: bool,
    key: String,
    value: String,
}

#[derive(Clone, Default)]
struct RequestSpec {
    method: Method,
    url: String,
    params: Vec<Row>,
    headers: Vec<Row>,
    body: String,
    body_kind: BodyKind,
    timeout: u32,
}

struct ResponseData {
    status: u16,
    status_text: String,
    elapsed_ms: f64,
    headers: Vec<(String, String)>,
    body: String,
    pretty: Option<String>,
    size: usize,
    shortened: bool,
}

struct Outcome {
    spec: RequestSpec,
    result: Result<ResponseData, String>,
}

#[derive(Clone)]
struct HistoryEntry {
    method: Method,
    url: String,
    params: Vec<Row>,
    headers: Vec<Row>,
    body: String,
    body_kind: BodyKind,
    timeout: u32,
    status: Option<u16>,
    elapsed_ms: f64,
    failed: bool,
}

/// Shortens long text for display without ever splitting a character.
fn head(text: &str, limit: usize, note: &str) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_string();
    out.push_str(note);
    out
}

fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, QUERY_SET).to_string()
}

fn build_url(base: &str, params: &[Row]) -> String {
    let mut url = base.trim().to_string();
    let pairs: Vec<(String, String)> = params
        .iter()
        .filter(|row| row.enabled && !row.key.trim().is_empty())
        .map(|row| (encode(row.key.trim()), encode(&row.value)))
        .collect();
    if pairs.is_empty() {
        return url;
    }
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    if url.contains('?') {
        url.push('&');
    } else {
        url.push('?');
    }
    url.push_str(&query);
    url
}

fn normalise_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("Enter a URL before sending the request.".to_string());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    Ok(format!("https://{trimmed}"))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn curl_command(spec: &RequestSpec, url: &str) -> String {
    let mut out = format!("curl -X {}", spec.method.name());
    out.push_str(&format!(" {}", shell_quote(url)));
    for row in spec
        .headers
        .iter()
        .filter(|r| r.enabled && !r.key.trim().is_empty())
    {
        out.push_str(&format!(
            " -H {}",
            shell_quote(&format!("{}: {}", row.key.trim(), row.value))
        ));
    }
    if spec.method.sends_body() && spec.body_kind != BodyKind::None && !spec.body.is_empty() {
        out.push_str(&format!(" --data-raw {}", shell_quote(&spec.body)));
    }
    out
}

fn status_color(status: u16) -> egui::Color32 {
    let p = theme::palette();
    match status {
        0..=299 => p.success,
        300..=399 => p.accent,
        400..=499 => p.warning,
        _ => p.danger,
    }
}

fn collect(response: ureq::Response, started: Instant) -> ResponseData {
    let status = response.status();
    let status_text = response.status_text().to_string();
    let names = response.headers_names();
    let headers: Vec<(String, String)> = names
        .iter()
        .map(|name| {
            let value = response.header(name).unwrap_or("").to_string();
            (name.clone(), value)
        })
        .collect();
    let content_type = response.header("content-type").unwrap_or("").to_lowercase();

    let text = match response.into_string() {
        Ok(text) => text,
        Err(err) => format!("(the response body could not be read: {err})"),
    };

    let size = text.len();
    let looks_like_json = content_type.contains("json")
        || text.trim_start().starts_with('{')
        || text.trim_start().starts_with('[');
    let pretty = if looks_like_json {
        serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| serde_json::to_string_pretty(&value).ok())
    } else {
        None
    };

    let shortened = size > BODY_VIEW_LIMIT;
    let body = head(
        &text,
        BODY_VIEW_LIMIT,
        "\n... the body was shortened for display ...",
    );

    ResponseData {
        status,
        status_text,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        headers,
        body,
        pretty,
        size,
        shortened,
    }
}

fn send(spec: RequestSpec) -> Outcome {
    let url = match normalise_url(&build_url(&spec.url, &spec.params)) {
        Ok(url) => url,
        Err(err) => {
            return Outcome {
                spec,
                result: Err(err),
            }
        }
    };

    let timeout = Duration::from_secs(spec.timeout.clamp(1, 120) as u64);
    let agent = crate::net::http_agent(timeout);
    let started = Instant::now();

    let mut request = agent.request(spec.method.name(), &url);
    let mut has_content_type = false;
    for row in spec
        .headers
        .iter()
        .filter(|r| r.enabled && !r.key.trim().is_empty())
    {
        let key = row.key.trim();
        if key.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        request = request.set(key, row.value.as_str());
    }
    if spec.method.sends_body() && spec.body_kind != BodyKind::None && !has_content_type {
        request = request.set("Content-Type", spec.body_kind.content_type());
    }

    let response =
        if spec.method.sends_body() && spec.body_kind != BodyKind::None && !spec.body.is_empty() {
            request.send_string(&spec.body)
        } else {
            request.call()
        };

    let result = match response {
        Ok(response) => Ok(collect(response, started)),
        Err(ureq::Error::Status(_, response)) => Ok(collect(response, started)),
        Err(ureq::Error::Transport(err)) => Err(format!("The request failed: {err}")),
    };

    Outcome { spec, result }
}

pub struct ApiClient {
    method: Method,
    url: String,
    params: Vec<Row>,
    headers: Vec<Row>,
    body: String,
    body_kind: BodyKind,
    timeout: u32,
    pane: Pane,
    response: Option<ResponseData>,
    error: Option<String>,
    history: Vec<HistoryEntry>,
    job: Job<Outcome>,
    confirm: ui::Confirm,
}

impl Default for ApiClient {
    fn default() -> Self {
        Self {
            method: Method::Get,
            url: String::new(),
            params: vec![Row {
                enabled: true,
                key: String::new(),
                value: String::new(),
            }],
            headers: vec![Row {
                enabled: true,
                key: "Accept".to_string(),
                value: "application/json".to_string(),
            }],
            body: String::new(),
            body_kind: BodyKind::None,
            timeout: 20,
            pane: Pane::Pretty,
            response: None,
            error: None,
            history: Vec::new(),
            job: Job::default(),
            confirm: ui::Confirm::new(
                "Clear the history",
                "Every saved request will be removed from the list.",
            )
            .with_yes("Clear"),
        }
    }
}

impl ApiClient {
    fn spec(&self) -> RequestSpec {
        RequestSpec {
            method: self.method,
            url: self.url.clone(),
            params: self.params.clone(),
            headers: self.headers.clone(),
            body: self.body.clone(),
            body_kind: self.body_kind,
            timeout: self.timeout,
        }
    }

    fn rows_ui(ui: &mut Ui, id: &str, rows: &mut Vec<Row>, key_hint: &str, value_hint: &str) {
        let value_width = (ui.available_width() * 0.4).clamp(120.0, 420.0);
        let mut remove: Option<usize> = None;
        egui::Grid::new(id)
            .num_columns(4)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for (index, row) in rows.iter_mut().enumerate() {
                    ui.checkbox(&mut row.enabled, "");
                    ui.add(
                        egui::TextEdit::singleline(&mut row.key)
                            .hint_text(key_hint)
                            .desired_width(170.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut row.value)
                            .hint_text(value_hint)
                            .desired_width(value_width),
                    );
                    if ui::icon_button(ui, "trash", "Remove this row").clicked() {
                        remove = Some(index);
                    }
                    ui.end_row();
                }
            });
        if let Some(index) = remove {
            if index < rows.len() {
                rows.remove(index);
            }
        }
        if ui::secondary_button(ui, "Add row").clicked() {
            rows.push(Row {
                enabled: true,
                key: String::new(),
                value: String::new(),
            });
        }
    }

    fn apply_outcome(&mut self, outcome: Outcome, ctx: &mut ToolCtx) {
        let spec = outcome.spec;
        match outcome.result {
            Ok(data) => {
                let status = data.status;
                self.error = None;
                self.history.insert(
                    0,
                    HistoryEntry {
                        method: spec.method,
                        url: spec.url.clone(),
                        params: spec.params.clone(),
                        headers: spec.headers.clone(),
                        body: spec.body.clone(),
                        body_kind: spec.body_kind,
                        timeout: spec.timeout,
                        status: Some(status),
                        elapsed_ms: data.elapsed_ms,
                        failed: false,
                    },
                );
                self.response = Some(data);
                if status >= 400 {
                    ctx.toasts.warning(format!("The server answered {status}"));
                } else {
                    ctx.toasts.success(format!("The server answered {status}"));
                }
            }
            Err(err) => {
                self.response = None;
                self.history.insert(
                    0,
                    HistoryEntry {
                        method: spec.method,
                        url: spec.url.clone(),
                        params: spec.params.clone(),
                        headers: spec.headers.clone(),
                        body: spec.body.clone(),
                        body_kind: spec.body_kind,
                        timeout: spec.timeout,
                        status: None,
                        elapsed_ms: 0.0,
                        failed: true,
                    },
                );
                self.error = Some(err.clone());
                ctx.toasts.error(err);
            }
        }
        self.history.truncate(MAX_HISTORY);
    }

    fn load(&mut self, index: usize, ctx: &mut ToolCtx) {
        let Some(entry) = self.history.get(index).cloned() else {
            return;
        };
        self.method = entry.method;
        self.url = entry.url;
        self.params = entry.params;
        self.headers = entry.headers;
        self.body = entry.body;
        self.body_kind = entry.body_kind;
        self.timeout = entry.timeout;
        ctx.toasts.info("The request was loaded from the history");
    }
}

impl Tool for ApiClient {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "api-client",
            "API Client",
            "Send HTTP requests and inspect responses",
            "send",
            Tab::Developer,
        )
        .with_keywords(&["http", "rest", "request", "postman", "curl"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = theme::palette();

        if let Some(outcome) = self.job.poll() {
            self.apply_outcome(outcome, ctx);
        }

        // ------------------------------------------------------------ request
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("api_method")
                    .selected_text(self.method.name())
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for method in Method::ALL {
                            ui.selectable_value(&mut self.method, method, method.name());
                        }
                    });

                let url_width = (ui.available_width() - 360.0).max(160.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("https://api.example.com/v1/items")
                        .desired_width(url_width),
                );

                let busy = self.job.is_running();
                if busy {
                    ui.spinner();
                }
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(RichText::new("Send").color(p.on_accent)).fill(p.accent),
                    )
                    .clicked()
                {
                    let spec = self.spec();
                    let egui = ctx.egui.clone();
                    self.job = Job::spawn(&egui, move || send(spec));
                }
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Timeout").color(p.muted));
                ui.add(egui::Slider::new(&mut self.timeout, 1..=120).suffix(" s"));
                ui.add_space(8.0);
                if ui::secondary_button(ui, "Copy as cURL").clicked() {
                    let spec = self.spec();
                    match normalise_url(&build_url(&spec.url, &spec.params)) {
                        Ok(url) => {
                            ui::copy_text(ui, curl_command(&spec, &url));
                            ctx.toasts.success("Copied the cURL command");
                        }
                        Err(err) => ctx.toasts.warning(err),
                    }
                }
                if ui::secondary_button(ui, "Clear").clicked() {
                    self.url.clear();
                    self.params.clear();
                    self.headers.clear();
                    self.body.clear();
                    self.body_kind = BodyKind::None;
                    self.response = None;
                    self.error = None;
                }
            });

            let preview = build_url(&self.url, &self.params);
            if !preview.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(crate::util::truncate_middle(&preview, 160))
                        .font(theme::mono(11.5))
                        .color(p.faint),
                );
            }
        });

        // -------------------------------------------------- params and headers
        ui.add_space(6.0);
        let wide = ui.available_width() > 900.0;
        if wide {
            ui::split_columns(ui, 2, |column, index| match index {
                0 => {
                    ui::card(column, |ui| {
                        ui::card_title(ui, "Query parameters");

                        ui.add_space(4.0);

                        Self::rows_ui(ui, "api_params", &mut self.params, "name", "value");
                    });
                }

                1 => {
                    ui::card(column, |ui| {
                        ui::card_title(ui, "Headers");

                        ui.add_space(4.0);

                        Self::rows_ui(ui, "api_headers", &mut self.headers, "header", "value");
                    });
                }

                _ => {}
            });
        } else {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Query parameters");
                ui.add_space(4.0);
                Self::rows_ui(ui, "api_params", &mut self.params, "name", "value");
            });
            ui.add_space(6.0);
            ui::card(ui, |ui| {
                ui::card_title(ui, "Headers");
                ui.add_space(4.0);
                Self::rows_ui(ui, "api_headers", &mut self.headers, "header", "value");
            });
        }

        // --------------------------------------------------------------- body
        ui.add_space(6.0);
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Body");
                ui.add_space(8.0);
                egui::ComboBox::from_id_salt("api_body_kind")
                    .selected_text(self.body_kind.label())
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for kind in BodyKind::ALL {
                            ui.selectable_value(&mut self.body_kind, kind, kind.label());
                        }
                    });
                if self.body_kind != BodyKind::None {
                    ui.label(
                        RichText::new(self.body_kind.content_type())
                            .font(theme::mono(11.5))
                            .color(p.muted),
                    );
                }
                if !self.method.sends_body() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new("This method sends no body").color(p.faint));
                    });
                }
            });
            if self.body_kind != BodyKind::None {
                ui.add_space(4.0);
                let hint = match self.body_kind {
                    BodyKind::Json => "{\n  \"name\": \"value\"\n}",
                    BodyKind::Form => "name=value&other=value",
                    _ => "plain text body",
                };
                if self.body.is_empty() {
                    ui.label(RichText::new(format!("Example: {hint}")).color(p.faint));
                }
                ui::code_editor(ui, "api_body", &mut self.body, 140.0);
            }
        });

        // ----------------------------------------------------------- response
        ui.add_space(6.0);
        if let Some(err) = &self.error {
            egui::Frame::none()
                .fill(p.danger_soft())
                .stroke(egui::Stroke::new(1.0_f32, p.danger))
                .rounding(theme::rounding(theme::radius()))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        crate::icons::show(ui, "alert-circle", 16.0, p.danger);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("The request failed")
                                .font(theme::font(13.0, "semibold"))
                                .color(p.danger),
                        );
                    });
                    ui.label(RichText::new(err).color(p.text));
                });
            ui.add_space(6.0);
        }

        match &self.response {
            None => {
                if self.error.is_none() {
                    ui::card(ui, |ui| {
                        ui::empty_state(
                            ui,
                            "send",
                            "No response yet",
                            "Build a request above and press Send.",
                        );
                    });
                }
            }
            Some(data) => {
                let status = data.status;
                let color = status_color(status);
                ui::card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui::badge(ui, &format!("{} {}", status, data.status_text), color);
                        ui::badge(ui, &format!("{:.0} ms", data.elapsed_ms), p.muted);
                        ui::badge(ui, &crate::util::format_bytes(data.size as u64), p.muted);
                        if data.shortened {
                            ui::badge(ui, "shortened for display", p.warning);
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let mut pane = self.pane;
                        if ui
                            .selectable_label(pane == Pane::Pretty, "Pretty")
                            .clicked()
                        {
                            pane = Pane::Pretty;
                        }
                        if ui.selectable_label(pane == Pane::Raw, "Raw").clicked() {
                            pane = Pane::Raw;
                        }
                        if ui
                            .selectable_label(pane == Pane::Headers, "Headers")
                            .clicked()
                        {
                            pane = Pane::Headers;
                        }
                        self.pane = pane;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui::secondary_button(ui, "Copy body").clicked() {
                                ui::copy_text(ui, data.body.clone());
                                ctx.toasts.success("Copied the response body");
                            }
                        });
                    });
                    ui.add_space(4.0);

                    match self.pane {
                        Pane::Pretty | Pane::Raw => {
                            let text = match (self.pane, &data.pretty) {
                                (Pane::Pretty, Some(pretty)) => pretty.clone(),
                                _ => data.body.clone(),
                            };
                            let mut view = text;
                            ui::code_editor(ui, "api_response", &mut view, 220.0);
                        }
                        Pane::Headers => {
                            egui::ScrollArea::vertical()
                                .id_salt("api_response_headers")
                                .auto_shrink([false, false])
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    for (name, value) in &data.headers {
                                        ui::kv_row_mono(
                                            ui,
                                            name,
                                            &crate::util::truncate_middle(value, 120),
                                        );
                                    }
                                });
                        }
                    }
                });
            }
        }

        // ------------------------------------------------------------ history
        ui.add_space(6.0);
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "History");
                ui.add_space(6.0);
                ui::badge(ui, &format!("{} entries", self.history.len()), p.muted);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui::danger_button(ui, "Clear history").clicked() {
                        if ctx.config.confirm_destructive {
                            self.confirm.open = true;
                        } else {
                            self.history.clear();
                        }
                    }
                });
            });
            ui.add_space(4.0);
            if self.history.is_empty() {
                ui.label(
                    RichText::new("Every request you send is listed here and can be reloaded.")
                        .color(p.muted),
                );
            } else {
                let mut load: Option<usize> = None;
                egui::ScrollArea::vertical()
                    .id_salt("api_history")
                    .auto_shrink([false, false])
                    .max_height(200.0)
                    .show_rows(ui, 26.0, self.history.len(), |ui, range| {
                        for index in range {
                            let entry = &self.history[index];
                            ui.horizontal(|ui| {
                                ui::badge(ui, entry.method.name(), p.accent);
                                if entry.failed {
                                    ui::badge(ui, "failed", p.danger);
                                } else if let Some(code) = entry.status {
                                    ui::badge(ui, &code.to_string(), status_color(code));
                                }
                                ui.label(
                                    RichText::new(crate::util::truncate_middle(&entry.url, 80))
                                        .font(theme::mono(12.0))
                                        .color(p.text),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui::secondary_button(ui, "Load").clicked() {
                                            load = Some(index);
                                        }
                                        if entry.elapsed_ms > 0.0 {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{:.0} ms",
                                                    entry.elapsed_ms
                                                ))
                                                .color(p.muted),
                                            );
                                        }
                                    },
                                );
                            });
                        }
                    });
                if let Some(index) = load {
                    self.load(index, ctx);
                }
            }
        });

        let history_ref = &mut self.history;
        self.confirm.show(ctx.egui, || {
            history_ref.clear();
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(ApiClient::default()));
}
