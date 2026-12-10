//! Encoding Tools.
//!
//! Encodes and decodes text with Base64 (standard and URL safe), Base32, hex,
//! URL percent encoding, HTML entities, binary and ASCII representations, and
//! computes MD5, SHA-1 and SHA-256 digests. Errors for invalid input are shown
//! as readable messages.

use egui::{RichText, Ui};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::time::{Duration, Instant};

use crate::registry::Registry;
use crate::theme;
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const DEBOUNCE: Duration = Duration::from_millis(180);
const OUTPUT_VIEW_LIMIT: usize = 120_000;

/// Everything except the unreserved characters of RFC 3986 is escaped.
const URL_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Codec {
    Base64,
    Base64Url,
    Base32,
    Hex,
    Url,
    Html,
    Binary,
    Ascii,
    Md5,
    Sha1,
    Sha256,
}

impl Default for Codec {
    fn default() -> Self {
        Codec::Base64
    }
}

impl Codec {
    const ALL: [Codec; 11] = [
        Codec::Base64,
        Codec::Base64Url,
        Codec::Base32,
        Codec::Hex,
        Codec::Url,
        Codec::Html,
        Codec::Binary,
        Codec::Ascii,
        Codec::Md5,
        Codec::Sha1,
        Codec::Sha256,
    ];

    fn label(self) -> &'static str {
        match self {
            Codec::Base64 => "Base64 (standard)",
            Codec::Base64Url => "Base64 (URL safe)",
            Codec::Base32 => "Base32",
            Codec::Hex => "Hexadecimal",
            Codec::Url => "URL percent encoding",
            Codec::Html => "HTML entities",
            Codec::Binary => "Binary",
            Codec::Ascii => "ASCII codes",
            Codec::Md5 => "MD5 hash",
            Codec::Sha1 => "SHA-1 hash",
            Codec::Sha256 => "SHA-256 hash",
        }
    }

    fn explanation(self) -> &'static str {
        match self {
            Codec::Base64 => "Base64 turns bytes into 64 safe ASCII characters using + and / with = padding.",
            Codec::Base64Url => "URL safe Base64 uses - and _ instead of + and / and carries no padding, so it fits in URLs and tokens.",
            Codec::Base32 => "Base32 uses the letters A to Z and the digits 2 to 7, padded with = to a multiple of 8 characters.",
            Codec::Hex => "Hexadecimal writes every byte as two characters from 0 to 9 and a to f.",
            Codec::Url => "Percent encoding escapes every character that is not unreserved in a URL, so text can travel in a query string.",
            Codec::Html => "HTML entities escape &, <, >, quotes and other characters so text can be placed inside markup.",
            Codec::Binary => "Binary writes every byte of the text as a group of 8 bits, separated by spaces.",
            Codec::Ascii => "ASCII codes write every byte of the text as its decimal value, separated by spaces.",
            Codec::Md5 => "MD5 is a 128 bit digest. It is one way: it can be computed but never decoded.",
            Codec::Sha1 => "SHA-1 is a 160 bit digest. It is one way: it can be computed but never decoded.",
            Codec::Sha256 => "SHA-256 is a 256 bit digest. It is one way: it can be computed but never decoded.",
        }
    }

    fn one_way(self) -> bool {
        matches!(self, Codec::Md5 | Codec::Sha1 | Codec::Sha256)
    }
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

fn bytes_to_text(bytes: Vec<u8>) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|_| "the decoded bytes are not valid UTF-8 text".to_string())
}

fn decode_base64(input: &str) -> Result<String, String> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
    use base64::Engine;
    let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("the input is empty".to_string());
    }
    let bytes = match STANDARD.decode(&cleaned) {
        Ok(bytes) => bytes,
        Err(_) => STANDARD_NO_PAD
            .decode(&cleaned)
            .map_err(|err| format!("not valid standard Base64: {err}"))?,
    };
    bytes_to_text(bytes)
}

fn decode_base64url(input: &str) -> Result<String, String> {
    use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
    use base64::Engine;
    let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("the input is empty".to_string());
    }
    let bytes = match URL_SAFE_NO_PAD.decode(&cleaned) {
        Ok(bytes) => bytes,
        Err(_) => URL_SAFE
            .decode(&cleaned)
            .map_err(|err| format!("not valid URL safe Base64: {err}"))?,
    };
    bytes_to_text(bytes)
}

fn decode_base32(input: &str) -> Result<String, String> {
    let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("the input is empty".to_string());
    }
    let upper = cleaned.to_uppercase();
    let bytes = base32::decode(base32::Alphabet::Rfc4648 { padding: true }, &upper)
        .or_else(|| base32::decode(base32::Alphabet::Rfc4648 { padding: false }, &upper))
        .ok_or_else(|| "not valid Base32 (RFC 4648) text".to_string())?;
    bytes_to_text(bytes)
}

fn decode_hex(input: &str) -> Result<String, String> {
    let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err("the input is empty".to_string());
    }
    let bytes = hex::decode(&cleaned).map_err(|err| format!("not valid hexadecimal: {err}"))?;
    bytes_to_text(bytes)
}

fn decode_binary(input: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    for token in input.split_whitespace() {
        if token.len() != 8 {
            return Err(format!("'{token}' is not a group of 8 bits"));
        }
        if !token.chars().all(|c| c == '0' || c == '1') {
            return Err(format!("'{token}' contains characters other than 0 and 1"));
        }
        let value = u8::from_str_radix(token, 2)
            .map_err(|err| format!("'{token}' is not a byte: {err}"))?;
        bytes.push(value);
    }
    if bytes.is_empty() {
        return Err("no groups of 8 bits were found".to_string());
    }
    bytes_to_text(bytes)
}

fn decode_ascii(input: &str) -> Result<String, String> {
    let mut bytes = Vec::new();
    for token in input.split_whitespace() {
        let value: u32 = token
            .parse()
            .map_err(|_| format!("'{token}' is not a decimal number"))?;
        if value > 255 {
            return Err(format!("{value} is larger than a byte (255)"));
        }
        bytes.push(value as u8);
    }
    if bytes.is_empty() {
        return Err("no numbers were found".to_string());
    }
    bytes_to_text(bytes)
}

fn hash_md5(bytes: &[u8]) -> String {
    use md5::Digest;
    let mut hasher = md5::Md5::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn hash_sha1(bytes: &[u8]) -> String {
    use sha1::Digest;
    let mut hasher = sha1::Sha1::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn hash_sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn encode(codec: Codec, input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let out = match codec {
        Codec::Base64 => {
            use base64::engine::general_purpose::STANDARD;
            use base64::Engine;
            STANDARD.encode(bytes)
        }
        Codec::Base64Url => {
            use base64::engine::general_purpose::URL_SAFE_NO_PAD;
            use base64::Engine;
            URL_SAFE_NO_PAD.encode(bytes)
        }
        Codec::Base32 => base32::encode(base32::Alphabet::Rfc4648 { padding: true }, bytes),
        Codec::Hex => hex::encode(bytes),
        Codec::Url => utf8_percent_encode(input, URL_SET).to_string(),
        Codec::Html => html_escape::encode_text(input).to_string(),
        Codec::Binary => bytes
            .iter()
            .map(|b| format!("{b:08b}"))
            .collect::<Vec<_>>()
            .join(" "),
        Codec::Ascii => bytes
            .iter()
            .map(|b| b.to_string())
            .collect::<Vec<_>>()
            .join(" "),
        Codec::Md5 => hash_md5(bytes),
        Codec::Sha1 => hash_sha1(bytes),
        Codec::Sha256 => hash_sha256(bytes),
    };
    Ok(out)
}

fn decode(codec: Codec, input: &str) -> Result<String, String> {
    if codec.one_way() {
        return Err(format!(
            "{} is a one way hash, it cannot be decoded.",
            codec.label()
        ));
    }
    match codec {
        Codec::Base64 => decode_base64(input),
        Codec::Base64Url => decode_base64url(input),
        Codec::Base32 => decode_base32(input),
        Codec::Hex => decode_hex(input),
        Codec::Url => percent_decode_str(input)
            .decode_utf8()
            .map(|text| text.to_string())
            .map_err(|err| format!("not valid percent encoded UTF-8: {err}")),
        Codec::Html => Ok(html_escape::decode_html_entities(input).to_string()),
        Codec::Binary => decode_binary(input),
        Codec::Ascii => decode_ascii(input),
        Codec::Md5 | Codec::Sha1 | Codec::Sha256 => {
            Err("This codec cannot be decoded.".to_string())
        }
    }
}

fn convert(codec: Codec, decode_direction: bool, input: &str) -> Result<String, String> {
    if input.is_empty() {
        return Err("The input is empty.".to_string());
    }
    if decode_direction {
        decode(codec, input)
    } else {
        encode(codec, input)
    }
}

#[derive(Default)]
pub struct EncodingTools {
    codec: Codec,
    decode_direction: bool,
    input: String,
    output: String,
    error: Option<String>,
    chain: bool,
    chain_pending: bool,
    job: Job<Result<String, String>>,
    dirty_since: Option<Instant>,
}

impl EncodingTools {
    fn mark_dirty(&mut self) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let input = self.input.clone();
        let codec = self.codec;
        let direction = self.decode_direction;
        self.job = Job::spawn(ctx, move || convert(codec, direction, &input));
        self.dirty_since = None;
    }

    fn apply(&mut self, result: Result<String, String>) {
        match result {
            Ok(text) => {
                self.error = None;
                if self.chain && self.chain_pending {
                    self.input = text.clone();
                }
                self.output = text;
            }
            Err(err) => {
                self.error = Some(err);
                self.output.clear();
            }
        }
        self.chain_pending = false;
    }
}

impl Tool for EncodingTools {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "encoding-tools",
            "Encoding Tools",
            "Base64, URL, hex and HTML encoding",
            "binary",
            Tab::Developer,
        )
        .with_keywords(&["base64", "url encode", "hex", "html entities", "base32"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = theme::palette();

        if let Some(result) = self.job.poll() {
            self.apply(result);
        }

        // ------------------------------------------------------------ toolbar
        let mut force = false;
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("enc_codec")
                    .selected_text(self.codec.label())
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for codec in Codec::ALL {
                            if ui.selectable_value(&mut self.codec, codec, codec.label()).clicked() {
                                self.mark_dirty();
                            }
                        }
                    });

                let mut direction = self.decode_direction;
                if ui.selectable_label(!direction, "Encode").clicked() {
                    direction = false;
                }
                if ui.selectable_label(direction, "Decode").clicked() {
                    direction = true;
                }
                if direction != self.decode_direction {
                    self.decode_direction = direction;
                    self.mark_dirty();
                }

                ui.add_space(8.0);
                let mut chain = self.chain;
                if ui::switch(ui, &mut chain).changed() {
                    self.chain = chain;
                    if !chain {
                        self.mark_dirty();
                    }
                }
                ui.label(RichText::new("Chain output into input").color(p.muted))
                    .on_hover_text("When enabled the conversion waits for a click and the output replaces the input, so several steps can be applied one after another.");

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.input.clear();
                        self.output.clear();
                        self.error = None;
                        self.dirty_since = None;
                    }
                    if ui::secondary_button(ui, "Swap direction").clicked() {
                        self.decode_direction = !self.decode_direction;
                        self.mark_dirty();
                    }
                    if self.chain {
                        if ui::primary_button(ui, "Chain step").clicked() {
                            self.chain_pending = true;
                            force = true;
                        }
                    } else if ui::secondary_button(ui, "Feed output to input").clicked() {
                        if self.output.is_empty() {
                            ctx.toasts.warning("There is no output to feed back");
                        } else {
                            self.input = self.output.clone();
                            self.mark_dirty();
                        }
                    }
                });
            });

            ui.add_space(4.0);
            ui.label(RichText::new(self.codec.explanation()).color(p.muted));
            if self.codec.one_way() && self.decode_direction {
                ui.label(
                    RichText::new("Switch to Encode: a hash cannot be reversed.").color(p.warning),
                );
            }
        });
        if force {
            self.start(ctx.egui);
        }

        if let Some(err) = &self.error {
            ui.add_space(6.0);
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
                            RichText::new("The input cannot be converted")
                                .font(theme::font(13.0, "semibold"))
                                .color(p.danger),
                        );
                    });
                    ui.label(RichText::new(err).color(p.text));
                });
        }

        if self.job.is_running() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Converting on a background thread...").color(p.muted));
            });
        }

        // -------------------------------------------------------------- panes
        ui.add_space(6.0);
        let height = (ui.available_height() - 20.0).max(180.0);
        let wide = ui.available_width() > 880.0;
        let mut input_changed = false;

        if wide {
            ui::split_columns(ui, 2, |column, index| match index {
                0 => {
                    ui::card(column, |ui| {
                        ui.horizontal(|ui| {
                            ui::card_title(ui, "Input");

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui::icon_button(ui, "copy", "Copy the input").clicked() {
                                        ui::copy_text(ui, self.input.clone());
                                    }

                                    ui::badge(ui, &format!("{} bytes", self.input.len()), p.muted);
                                },
                            );
                        });

                        ui.add_space(4.0);

                        if ui::code_editor(ui, "enc_input", &mut self.input, height).changed() {
                            input_changed = true;
                        }
                    });
                }

                1 => {
                    ui::card(column, |ui| {
                        ui.horizontal(|ui| {
                            ui::card_title(ui, "Output");

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui::icon_button(ui, "copy", "Copy the output").clicked() {
                                        if self.output.is_empty() {
                                            ctx.toasts.warning("There is no output to copy");
                                        } else {
                                            ui::copy_text(ui, self.output.clone());

                                            ctx.toasts.success("Copied the output");
                                        }
                                    }

                                    ui::badge(ui, &format!("{} bytes", self.output.len()), p.muted);
                                },
                            );
                        });

                        ui.add_space(4.0);

                        if self.output.is_empty() {
                            ui::empty_state(
                                ui,
                                "binary",
                                "Nothing to show",
                                "Type or paste text on the left.",
                            );
                        } else {
                            let mut view = head(

                                            &self.output,

                                            OUTPUT_VIEW_LIMIT,

                                            "\n... shortened for display, the copy button keeps the whole text ...",

                                        );

                            ui::code_editor(ui, "enc_output", &mut view, height);
                        }
                    });
                }

                _ => {}
            });
        } else {
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::card_title(ui, "Input");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::icon_button(ui, "copy", "Copy the input").clicked() {
                            ui::copy_text(ui, self.input.clone());
                        }
                        ui::badge(ui, &format!("{} bytes", self.input.len()), p.muted);
                    });
                });
                ui.add_space(4.0);
                if ui::code_editor(ui, "enc_input", &mut self.input, height * 0.45).changed() {
                    input_changed = true;
                }
            });
            ui.add_space(6.0);
            ui::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui::card_title(ui, "Output");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::icon_button(ui, "copy", "Copy the output").clicked() {
                            if self.output.is_empty() {
                                ctx.toasts.warning("There is no output to copy");
                            } else {
                                ui::copy_text(ui, self.output.clone());
                                ctx.toasts.success("Copied the output");
                            }
                        }
                        ui::badge(ui, &format!("{} bytes", self.output.len()), p.muted);
                    });
                });
                ui.add_space(4.0);
                let mut view = head(
                    &self.output,
                    OUTPUT_VIEW_LIMIT,
                    "\n... shortened for display, the copy button keeps the whole text ...",
                );
                ui::code_editor(ui, "enc_output", &mut view, height * 0.45);
            });
        }

        if input_changed {
            if self.chain {
                self.dirty_since = None;
            } else {
                self.mark_dirty();
            }
        }

        // ------------------------------------------------ background conversion
        if !self.chain && !self.job.is_running() {
            match self.dirty_since {
                Some(since) if since.elapsed() >= DEBOUNCE => self.start(ctx.egui),
                Some(since) => ctx
                    .egui
                    .request_repaint_after(DEBOUNCE.saturating_sub(since.elapsed())),
                None => {}
            }
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(EncodingTools::default()));
}
