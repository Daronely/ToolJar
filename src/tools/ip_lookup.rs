//! IP Lookup tool.
//!
//! Sends a plain HTTP GET to the free ip-api.com endpoint and parses the JSON
//! answer into local structs. Everything runs on a background job.

use std::time::Duration;

use egui::{Key, RichText, TextEdit, Ui};
use serde::Deserialize;

use crate::registry::Registry;
use crate::theme::{self, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const FIELDS: &str = "status,message,query,country,countryCode,region,regionName,city,zip,lat,lon,timezone,isp,org,as,asname,mobile,proxy,hosting";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct IpApi {
    status: Option<String>,
    message: Option<String>,
    query: Option<String>,
    country: Option<String>,
    #[serde(rename = "countryCode")]
    country_code: Option<String>,
    #[serde(rename = "regionName")]
    region_name: Option<String>,
    city: Option<String>,
    zip: Option<String>,
    lat: Option<f64>,
    lon: Option<f64>,
    timezone: Option<String>,
    isp: Option<String>,
    org: Option<String>,
    #[serde(rename = "as")]
    asn: Option<String>,
    asname: Option<String>,
    mobile: Option<bool>,
    proxy: Option<bool>,
    hosting: Option<bool>,
}

impl IpApi {
    fn text(value: &Option<String>) -> String {
        match value {
            Some(v) if !v.trim().is_empty() => v.clone(),
            _ => "-".to_string(),
        }
    }

    fn coordinates(&self) -> String {
        match (self.lat, self.lon) {
            (Some(lat), Some(lon)) => format!("{lat:.4}, {lon:.4}"),
            _ => "-".to_string(),
        }
    }
}

// ----------------------------------------------------------------------- tool

pub struct IpLookup {
    input: String,
    job: Job<Result<IpApi, String>>,
    result: Option<IpApi>,
    error: Option<String>,
    note: String,
    last_query: String,
}

impl Default for IpLookup {
    fn default() -> Self {
        Self {
            input: String::new(),
            job: Job::default(),
            result: None,
            error: None,
            note: String::new(),
            last_query: String::new(),
        }
    }
}

impl IpLookup {
    fn start(&mut self, ctx: &egui::Context, own_ip: bool) {
        let query = if own_ip {
            String::new()
        } else {
            let trimmed = self.input.trim().to_string();
            if trimmed.is_empty() {
                self.error = Some("Enter an IP address, or use My public IP.".to_string());
                return;
            }
            if !trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == ':' || c == '-')
            {
                self.error = Some("Only IP addresses and host names are accepted.".to_string());
                return;
            }
            trimmed
        };

        self.error = None;
        self.last_query = if query.is_empty() {
            "your public IP".to_string()
        } else {
            query.clone()
        };
        self.job = Job::spawn(ctx, move || fetch(if query.is_empty() { None } else { Some(query) }));
    }

    fn controls(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let running = self.job.is_running();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Address");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 300.0).max(140.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.input)
                        .hint_text("IPv4 or IPv6 address, for example 1.1.1.1")
                        .desired_width(width),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if running {
                    ui::badge(ui, "looking up", palette().accent);
                } else if ui::primary_button(ui, "Look up").clicked() || enter {
                    self.start(ctx.egui, false);
                }
                if ui::secondary_button(ui, "My public IP").clicked() && !running {
                    self.start(ctx.egui, true);
                }
                if ui::secondary_button(ui, "Clear").clicked() && !running {
                    self.result = None;
                    self.error = None;
                    self.note.clear();
                }
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new("Geolocation and ASN data come from ip-api.com. The free endpoint allows about 45 lookups per minute.")
                    .font(theme::font(11.0, "medium"))
                    .color(palette().faint),
            );

            if let Some(error) = self.error.clone() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    crate::icons::show(ui, "alert-circle", 15.0, palette().danger);
                    ui.label(RichText::new(error).color(palette().danger));
                });
            }
        });
    }

    fn details(&mut self, ui: &mut Ui) {
        let p = palette();
        let Some(result) = self.result.clone() else {
            if self.error.is_none() {
                ui::card(ui, |ui| {
                    ui::empty_state(
                        ui,
                        "map-pin",
                        "Nothing looked up yet",
                        "Enter an address or look up your own public IP.",
                    );
                });
            }
            return;
        };

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Result");
                ui.add_space(6.0);
                if !self.note.is_empty() {
                    ui::badge(ui, &self.note, p.muted);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui::copy_button(ui, &summary_text(&result));
                });
            });
            ui.add_space(8.0);

            ui::kv_row_mono(ui, "Address", &IpApi::text(&result.query));
            ui::kv_row(
                ui,
                "Country",
                &match (&result.country, &result.country_code) {
                    (Some(country), Some(code)) if !country.is_empty() => format!("{country} ({code})"),
                    (Some(country), _) if !country.is_empty() => country.clone(),
                    _ => "-".to_string(),
                },
            );
            ui::kv_row(ui, "Region", &IpApi::text(&result.region_name));
            ui::kv_row(ui, "City", &IpApi::text(&result.city));
            ui::kv_row(ui, "Postal code", &IpApi::text(&result.zip));
            ui::kv_row(ui, "Time zone", &IpApi::text(&result.timezone));
            ui::kv_row_mono(ui, "Coordinates", &result.coordinates());
            ui::kv_row(ui, "ISP", &IpApi::text(&result.isp));
            ui::kv_row(ui, "Organisation", &IpApi::text(&result.org));
            ui::kv_row_mono(ui, "ASN", &IpApi::text(&result.asn));
            ui::kv_row(ui, "AS name", &IpApi::text(&result.asname));

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                flag_badge(ui, "Proxy", result.proxy.unwrap_or(false), p.warning);
                flag_badge(ui, "Hosting", result.hosting.unwrap_or(false), p.accent);
                flag_badge(ui, "Mobile", result.mobile.unwrap_or(false), p.success);
                if !result.proxy.unwrap_or(false)
                    && !result.hosting.unwrap_or(false)
                    && !result.mobile.unwrap_or(false)
                {
                    ui.label(
                        RichText::new("No proxy, hosting or mobile flags reported.")
                            .font(theme::font(12.0, "medium"))
                            .color(p.muted),
                    );
                }
            });
        });
    }
}

impl Tool for IpLookup {
    fn info(&self) -> ToolInfo {
        ToolInfo::new("ip-lookup", "IP Lookup", "Look up geolocation and ASN information", "map-pin", Tab::Network)
            .with_keywords(&["geoip", "location", "asn", "whois"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if let Some(outcome) = self.job.poll() {
            match outcome {
                Ok(data) => {
                    self.note = format!("looked up {}", self.last_query);
                    self.result = Some(data);
                    self.error = None;
                    ctx.toasts.success("Lookup finished");
                }
                Err(e) => {
                    self.error = Some(e.clone());
                    ctx.toasts.error(e);
                }
            }
        }

        ui::scroll_area(ui, "ip_lookup_scroll", |ui| {
            self.controls(ui, ctx);
            ui.add_space(10.0);
            self.details(ui);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(IpLookup::default()));
}

// ------------------------------------------------------------------- helpers

fn flag_badge(ui: &mut Ui, label: &str, on: bool, color: egui::Color32) {
    let p = palette();
    if on {
        ui::badge(ui, label, color);
    } else {
        ui.label(RichText::new(format!("no {label}")).font(theme::font(11.0, "medium")).color(p.faint));
    }
    ui.add_space(6.0);
}

fn summary_text(data: &IpApi) -> String {
    format!(
        "{}\nCountry: {}\nRegion: {}\nCity: {}\nISP: {}\nASN: {}\nTime zone: {}\nCoordinates: {}",
        IpApi::text(&data.query),
        IpApi::text(&data.country),
        IpApi::text(&data.region_name),
        IpApi::text(&data.city),
        IpApi::text(&data.isp),
        IpApi::text(&data.asn),
        IpApi::text(&data.timezone),
        data.coordinates()
    )
}

fn fetch(query: Option<String>) -> Result<IpApi, String> {
    let url = match &query {
        Some(ip) => format!("http://ip-api.com/json/{ip}?fields={FIELDS}"),
        None => format!("http://ip-api.com/json/?fields={FIELDS}"),
    };
    let agent = crate::net::http_agent(Duration::from_secs(8));
    let body = match agent.get(&url).call() {
        Ok(response) => response
            .into_string()
            .map_err(|e| format!("cannot read the answer from the lookup service: {e}"))?,
        Err(ureq::Error::Status(code, _)) => {
            if code == 429 {
                return Err(
                    "ip-api.com is rate limiting this machine (about 45 lookups per minute). Try again in a minute."
                        .to_string(),
                );
            }
            return Err(format!("the lookup service answered with HTTP {code}."));
        }
        Err(ureq::Error::Transport(e)) => {
            return Err(format!("no connection to the lookup service: {e}"));
        }
    };

    let parsed: IpApi =
        serde_json::from_str(&body).map_err(|e| format!("the lookup service sent an unexpected answer: {e}"))?;
    if parsed.status.as_deref() != Some("success") {
        let message = parsed
            .message
            .clone()
            .unwrap_or_else(|| "the lookup failed for an unknown reason".to_string());
        return Err(format!("ip-api.com rejected the query: {message}"));
    }
    Ok(parsed)
}
