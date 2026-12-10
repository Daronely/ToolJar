//! JWT Decoder tool.
//!
//! Splits a compact JSON Web Token, base64url decodes the header and the
//! payload, pretty prints them and turns the common time claims into readable
//! dates. The signature is never verified: no key is used anywhere.

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::{DateTime, Utc};
use egui::{RichText, Ui};

use crate::registry::Registry;
use crate::theme;
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const SAMPLE: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6InRvb2xqYXItZGVtbyJ9.eyJpc3MiOiJodHRwczovL3Rvb2xqYXIuZXhhbXBsZSIsInN1YiI6IjQyODciLCJhdWQiOlsiYXBpLXRvb2xqYXIiLCJhcGktc2Vjb25kIl0sImV4cCI6MTg5MzQ1NjAwMCwiaWF0IjoxNzAwMDAwMDAwLCJuYmYiOjE3MDAwMDAwMDAsInNjb3BlIjoicmVhZCB0b29scyJ9.c2lnbmF0dXJlLW5vdC12ZXJpZmllZA";

/// One decoded claim row.
struct ClaimRow {
    name: &'static str,
    raw: String,
    human: String,
    /// Colour hint: None = normal, Some(true) = good, Some(false) = problem.
    state: Option<bool>,
}

struct Decoded {
    segments: usize,
    header_raw: String,
    payload_raw: String,
    signature_raw: String,
    header_text: String,
    payload_text: String,
    header_json: Option<String>,
    payload_json: Option<String>,
    alg: String,
    typ: String,
    kid: String,
    signature_present: bool,
    signature_bytes: usize,
    claims: Vec<ClaimRow>,
    warnings: Vec<String>,
}

fn b64url(segment: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = segment.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("the segment is empty".to_string());
    }
    if let Ok(bytes) = URL_SAFE_NO_PAD.decode(&cleaned) {
        return Ok(bytes);
    }
    if let Ok(bytes) = URL_SAFE.decode(&cleaned) {
        return Ok(bytes);
    }
    if let Ok(bytes) = STANDARD_NO_PAD.decode(&cleaned) {
        return Ok(bytes);
    }
    STANDARD
        .decode(&cleaned)
        .map_err(|err| format!("not valid base64url ({err})"))
}

fn decode_text(segment: &str) -> Result<String, String> {
    let bytes = b64url(segment)?;
    String::from_utf8(bytes).map_err(|_| "the segment is not UTF-8 text".to_string())
}

fn format_time(seconds: i64, now: i64) -> (String, String, Option<bool>) {
    let stamp = DateTime::<Utc>::from_timestamp(seconds, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| "out of range".to_string());
    let delta = seconds - now;
    let magnitude = crate::util::format_duration(delta.unsigned_abs());
    if delta > 0 {
        (stamp, format!("in {magnitude}"), Some(true))
    } else if delta < 0 {
        (stamp, format!("{magnitude} ago"), Some(false))
    } else {
        (stamp, "right now".to_string(), None)
    }
}

fn claim_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn claim_time(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|f| f as i64)),
        serde_json::Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn decode(token: &str) -> Result<Decoded, String> {
    let trimmed = token.trim();
    let trimmed = trimmed.strip_prefix("Bearer ").unwrap_or(trimmed);
    let trimmed = trimmed.strip_prefix("bearer ").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return Err("Paste a JSON Web Token to decode it.".to_string());
    }

    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err(format!(
            "A compact JWT has 3 segments separated by dots, this token has {}.",
            parts.len()
        ));
    }

    let header_text = decode_text(parts[0]).map_err(|err| format!("Header: {err}"))?;
    let payload_text = decode_text(parts[1]).map_err(|err| format!("Payload: {err}"))?;

    let header_value: Option<serde_json::Value> = serde_json::from_str(&header_text).ok();
    let payload_value: Option<serde_json::Value> = serde_json::from_str(&payload_text).ok();

    let header_json = header_value
        .as_ref()
        .and_then(|v| serde_json::to_string_pretty(v).ok());
    let payload_json = payload_value
        .as_ref()
        .and_then(|v| serde_json::to_string_pretty(v).ok());

    let mut warnings: Vec<String> = Vec::new();
    if header_value.is_none() {
        warnings.push("The header is not valid JSON, it is shown as raw text.".to_string());
    }
    if payload_value.is_none() {
        warnings.push("The payload is not valid JSON, it is shown as raw text.".to_string());
    }

    let get = |value: &Option<serde_json::Value>, key: &str| -> String {
        value
            .as_ref()
            .and_then(|v| v.get(key))
            .map(claim_string)
            .unwrap_or_default()
    };

    let alg = get(&header_value, "alg");
    let typ = get(&header_value, "typ");
    let kid = get(&header_value, "kid");

    let signature_raw = parts.get(2).copied().unwrap_or("").to_string();
    let signature_present = !signature_raw.trim().is_empty();
    let signature_bytes = if signature_present {
        b64url(&signature_raw).map(|b| b.len()).unwrap_or(0)
    } else {
        0
    };

    if parts.len() == 2 {
        warnings.push("The token has no signature segment.".to_string());
    }
    if alg.eq_ignore_ascii_case("none") || (parts.len() == 3 && !signature_present) {
        warnings.push("The token is unsigned (alg is none or the signature is empty).".to_string());
    }

    let now = Utc::now().timestamp();
    let mut claims: Vec<ClaimRow> = Vec::new();

    if let Some(value) = payload_value.as_ref() {
        for name in ["iss", "sub", "aud"] {
            if let Some(raw) = value.get(name) {
                claims.push(ClaimRow {
                    name: match name {
                        "iss" => "Issuer",
                        "sub" => "Subject",
                        _ => "Audience",
                    },
                    raw: claim_string(raw),
                    human: String::new(),
                    state: None,
                });
            }
        }

        for (name, label) in [
            ("exp", "Expires"),
            ("iat", "Issued at"),
            ("nbf", "Not before"),
        ] {
            if let Some(raw) = value.get(name) {
                let raw_text = claim_string(raw);
                match claim_time(raw) {
                    Some(seconds) => {
                        let (stamp, relative, state) = format_time(seconds, now);
                        let hint = match name {
                            "exp" => {
                                if seconds < now {
                                    warnings.push(format!("The token expired {relative}."));
                                    format!("expired {relative}")
                                } else {
                                    format!("expires {relative}")
                                }
                            }
                            "nbf" => {
                                if seconds > now {
                                    warnings.push(format!(
                                        "The token is not valid yet, it starts {relative}."
                                    ));
                                    format!("valid {relative}")
                                } else {
                                    format!("valid since {relative}")
                                }
                            }
                            _ => relative.clone(),
                        };
                        claims.push(ClaimRow {
                            name: label,
                            raw: raw_text,
                            human: format!("{stamp} ({hint})"),
                            state,
                        });
                    }
                    None => claims.push(ClaimRow {
                        name: label,
                        raw: raw_text,
                        human: "not a numeric timestamp".to_string(),
                        state: Some(false),
                    }),
                }
            }
        }

        for (name, label) in [
            ("jti", "Token id"),
            ("scope", "Scope"),
            ("azp", "Authorized party"),
        ] {
            if let Some(raw) = value.get(name) {
                claims.push(ClaimRow {
                    name: label,
                    raw: claim_string(raw),
                    human: String::new(),
                    state: None,
                });
            }
        }
    }

    if let Some(value) = header_value.as_ref() {
        if let Some(critical) = value.get("crit") {
            claims.push(ClaimRow {
                name: "Critical",
                raw: claim_string(critical),
                human: "extensions marked critical".to_string(),
                state: None,
            });
        }
    }

    Ok(Decoded {
        segments: parts.len(),
        header_raw: parts[0].to_string(),
        payload_raw: parts[1].to_string(),
        signature_raw,
        header_text,
        payload_text,
        header_json,
        payload_json,
        alg,
        typ,
        kid,
        signature_present,
        signature_bytes,
        claims,
        warnings,
    })
}

#[derive(Default)]
pub struct JwtDecoder {
    token: String,
    decoded: Option<Decoded>,
    error: Option<String>,
}

impl JwtDecoder {
    fn refresh(&mut self) {
        if self.token.trim().is_empty() {
            self.decoded = None;
            self.error = None;
            return;
        }
        match decode(&self.token) {
            Ok(decoded) => {
                self.decoded = Some(decoded);
                self.error = None;
            }
            Err(err) => {
                self.decoded = None;
                self.error = Some(err);
            }
        }
    }

    fn part_card(ui: &mut Ui, title: &str, raw: &str, body: &str, note: &str) {
        let p = theme::palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !raw.is_empty() {
                        if ui::secondary_button(ui, "Copy raw").clicked() {
                            ui::copy_text(ui, raw.to_string());
                        }
                    }
                    if !body.is_empty() && ui::secondary_button(ui, "Copy decoded").clicked() {
                        ui::copy_text(ui, body.to_string());
                    }
                });
            });
            if !note.is_empty() {
                ui.label(
                    RichText::new(note)
                        .font(theme::font(12.0, "medium"))
                        .color(p.muted),
                );
            }
            ui.add_space(4.0);
            let mut view = body.to_string();
            ui::code_editor(ui, ("jwt_part", title), &mut view, 150.0);
            if !raw.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Encoded segment")
                        .font(theme::font(11.0, "semibold"))
                        .color(p.faint),
                );
                ui.label(
                    RichText::new(crate::util::truncate_middle(raw, 160))
                        .font(theme::mono(11.5))
                        .color(p.muted),
                );
            }
        });
    }
}

impl Tool for JwtDecoder {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "jwt-decoder",
            "JWT Decoder",
            "Inspect JSON Web Token headers and payloads",
            "key-round",
            Tab::Developer,
        )
        .with_keywords(&["token", "jwt", "bearer", "claims"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = theme::palette();

        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Token");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.token.clear();
                        self.refresh();
                    }
                    if ui::secondary_button(ui, "Sample").clicked() {
                        self.token = SAMPLE.to_string();
                        self.refresh();
                    }
                    if ui::secondary_button(ui, "Copy token").clicked() {
                        if self.token.trim().is_empty() {
                            ctx.toasts.warning("There is no token to copy");
                        } else {
                            ui::copy_text(ui, self.token.clone());
                            ctx.toasts.success("Copied the token");
                        }
                    }
                });
            });
            ui.add_space(4.0);
            let before = self.token.clone();
            ui::code_editor(ui, "jwt_token", &mut self.token, 90.0);
            if self.token != before {
                self.refresh();
            }
        });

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
                            RichText::new("Malformed token")
                                .font(theme::font(13.0, "semibold"))
                                .color(p.danger),
                        );
                    });
                    ui.label(RichText::new(err).color(p.text));
                });
            ui.add_space(6.0);
            ui::empty_state(
                ui,
                "key-round",
                "Nothing decoded",
                "A valid compact token shows its header, payload and signature.",
            );
            return;
        }

        let Some(decoded) = &self.decoded else {
            ui::empty_state(
                ui,
                "key-round",
                "Nothing decoded",
                "Paste a token above to inspect it.",
            );
            return;
        };

        // ------------------------------------------------------------ summary
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui::badge(ui, &format!("{} segments", decoded.segments), p.accent);
                if !decoded.alg.is_empty() {
                    ui::badge(ui, &format!("alg {}", decoded.alg), p.accent);
                } else {
                    ui::badge(ui, "alg missing", p.warning);
                }
                if !decoded.typ.is_empty() {
                    ui::badge(ui, &format!("typ {}", decoded.typ), p.muted);
                }
                if !decoded.kid.is_empty() {
                    ui::badge(ui, &format!("kid {}", decoded.kid), p.muted);
                }
                if decoded.signature_present {
                    ui::badge(
                        ui,
                        &format!("signature {} bytes", decoded.signature_bytes),
                        p.success,
                    );
                } else {
                    ui::badge(ui, "no signature", p.warning);
                }
                ui::badge(ui, &format!("{} bytes", self.token.trim().len()), p.muted);
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                crate::icons::show(ui, "shield", 15.0, p.muted);
                ui.add_space(4.0);
                ui.label(
                    RichText::new("The signature is not verified. This tool never uses a key, it only decodes the token.")
                        .color(p.muted),
                );
            });
        });

        for warning in &decoded.warnings {
            ui.add_space(6.0);
            egui::Frame::none()
                .fill(p.warning_soft())
                .stroke(egui::Stroke::new(1.0_f32, p.warning))
                .rounding(theme::rounding(theme::radius()))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        crate::icons::show(ui, "alert-triangle", 15.0, p.warning);
                        ui.add_space(4.0);
                        ui.label(RichText::new(warning).color(p.text));
                    });
                });
        }

        // ------------------------------------------------------------- claims
        if !decoded.claims.is_empty() {
            ui.add_space(6.0);
            ui::card(ui, |ui| {
                ui::card_title(ui, "Claims");
                ui.add_space(4.0);
                egui::Grid::new("jwt_claims")
                    .num_columns(3)
                    .spacing([16.0, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Claim").color(p.faint));
                        ui.label(RichText::new("Value").color(p.faint));
                        ui.label(RichText::new("Meaning").color(p.faint));
                        ui.end_row();
                        for row in &decoded.claims {
                            ui.label(RichText::new(row.name).color(p.muted));
                            ui.label(
                                RichText::new(&row.raw)
                                    .font(theme::mono(12.5))
                                    .color(p.text),
                            );
                            let color = match row.state {
                                Some(true) => p.success,
                                Some(false) => p.danger,
                                None => p.muted,
                            };
                            ui.label(RichText::new(&row.human).color(color));
                            ui.end_row();
                        }
                    });
            });
        }

        // -------------------------------------------------------------- parts
        ui.add_space(6.0);
        let wide = ui.available_width() > 900.0;
        let header_body = decoded
            .header_json
            .clone()
            .unwrap_or_else(|| decoded.header_text.clone());
        let payload_body = decoded
            .payload_json
            .clone()
            .unwrap_or_else(|| decoded.payload_text.clone());
        let header_note = if decoded.header_json.is_some() {
            "Decoded JSON"
        } else {
            "Decoded text (not JSON)"
        };
        let payload_note = if decoded.payload_json.is_some() {
            "Decoded JSON"
        } else {
            "Decoded text (not JSON)"
        };

        let signature_note = if decoded.signature_present {
            format!(
                "Present, {} decoded bytes. The signature is not verified here.",
                decoded.signature_bytes
            )
        } else {
            "Missing. The token carries no signature segment.".to_string()
        };

        if wide {
            ui::split_columns(ui, 3, |column, index| match index {
                0 => {
                    Self::part_card(
                        column,
                        "Header",
                        &decoded.header_raw,
                        &header_body,
                        header_note,
                    );
                }

                1 => {
                    Self::part_card(
                        column,
                        "Payload",
                        &decoded.payload_raw,
                        &payload_body,
                        payload_note,
                    );
                }

                2 => {
                    Self::part_card(
                        column,
                        "Signature",
                        &decoded.signature_raw,
                        &decoded.signature_raw,
                        &signature_note,
                    );
                }

                _ => {}
            });
        } else {
            Self::part_card(ui, "Header", &decoded.header_raw, &header_body, header_note);
            ui.add_space(6.0);
            Self::part_card(
                ui,
                "Payload",
                &decoded.payload_raw,
                &payload_body,
                payload_note,
            );
            ui.add_space(6.0);
            Self::part_card(
                ui,
                "Signature",
                &decoded.signature_raw,
                &decoded.signature_raw,
                &signature_note,
            );
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(JwtDecoder::default()));
}
