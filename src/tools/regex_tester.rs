//! Regex Tester tool.
//!
//! Compiles a pattern with the i, m, s and x flags, lists every match with its
//! capture groups, byte offsets and named groups, highlights the matches in
//! the test text and previews a replacement string.

use egui::text::{LayoutJob, TextFormat};
use egui::{RichText, Ui};
use regex::Regex;

use crate::registry::Registry;
use crate::theme;
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

/// Matches collected before the list stops growing.
const MAX_MATCHES: usize = 500;
/// Characters of test text handed to the highlighted view.
const HIGHLIGHT_LIMIT: usize = 20_000;
/// Characters of a match or group shown in the list.
const PREVIEW: usize = 160;

struct Library {
    name: &'static str,
    pattern: &'static str,
    sample: &'static str,
}

const LIBRARY: &[Library] = &[
    Library {
        name: "Email address",
        pattern: r"^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$",
        sample: "contact@example.com\nnot-an-email@\nbad@host",
    },
    Library {
        name: "URL",
        pattern: r"https?://[^\s/$.?#][^\s]*",
        sample: "Docs: https://example.com/guide and http://localhost:8080/api",
    },
    Library {
        name: "IPv4 address",
        pattern: r"\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b",
        sample: "10.0.0.1, 192.168.1.255 and 999.1.1.1",
    },
    Library {
        name: "IPv6 address",
        pattern: r"\b(?:[0-9A-Fa-f]{1,4}:){2,7}[0-9A-Fa-f]{1,4}\b",
        sample: "2001:0db8:85a3:0000:0000:8a2e:0370:7334 and fe80::1",
    },
    Library {
        name: "ISO date",
        pattern: r"\b(?<year>\d{4})-(?<month>\d{2})-(?<day>\d{2})\b",
        sample: "Released on 2024-05-17, updated 2025-01-02.",
    },
    Library {
        name: "Hex colour",
        pattern: r"#(?:[0-9A-Fa-f]{6}|[0-9A-Fa-f]{3})\b",
        sample: "Accent #4f8cff, background #0e1116, short #fff.",
    },
    Library {
        name: "Strong password",
        pattern: r"^(?=.*[a-z])(?=.*[A-Z])(?=.*\d)(?=.*[^A-Za-z0-9]).{8,}$",
        sample: "hunter2\nStr0ng!Pass\nalllowercase",
    },
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Flags {
    i: bool,
    m: bool,
    s: bool,
    x: bool,
}

struct MatchInfo {
    start: usize,
    end: usize,
    text: String,
    groups: Vec<Option<String>>,
    named: Vec<(String, Option<String>)>,
}

struct Analysis {
    matches: Vec<MatchInfo>,
    truncated: bool,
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

fn compile(pattern: &str, flags: Flags) -> Result<Regex, String> {
    let mut builder = regex::RegexBuilder::new(pattern);
    builder
        .case_insensitive(flags.i)
        .multi_line(flags.m)
        .dot_matches_new_line(flags.s)
        .ignore_whitespace(flags.x);
    builder.build().map_err(|err| err.to_string())
}

fn analyse(re: &Regex, text: &str) -> Analysis {
    let names: Vec<Option<&str>> = re.capture_names().collect();
    let mut matches = Vec::new();
    let mut truncated = false;
    for caps in re.captures_iter(text) {
        if matches.len() >= MAX_MATCHES {
            truncated = true;
            break;
        }
        let whole = match caps.get(0) {
            Some(m) => m,
            None => continue,
        };
        let groups: Vec<Option<String>> = (1..caps.len())
            .map(|index| caps.get(index).map(|m| m.as_str().to_string()))
            .collect();
        let named: Vec<(String, Option<String>)> = names
            .iter()
            .enumerate()
            .filter_map(|(index, name)| {
                name.map(|name| {
                    (
                        name.to_string(),
                        caps.get(index).map(|m| m.as_str().to_string()),
                    )
                })
            })
            .collect();
        matches.push(MatchInfo {
            start: whole.start(),
            end: whole.end(),
            text: whole.as_str().to_string(),
            groups,
            named,
        });
    }
    Analysis { matches, truncated }
}

fn highlight_job(text: &str, matches: &[MatchInfo]) -> LayoutJob {
    let p = theme::palette();
    let mut job = LayoutJob::default();
    let font = theme::mono(12.5);
    let plain = TextFormat::simple(font.clone(), p.text);
    let mut hit = TextFormat::simple(font, p.text);
    hit.background = theme::mix(p.card, p.accent, 0.45);

    let mut limit = text.len().min(HIGHLIGHT_LIMIT);
    while limit > 0 && !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let mut cursor = 0usize;
    for m in matches {
        if m.start >= limit {
            break;
        }
        let end = m.end.min(limit);
        if m.start > cursor {
            job.append(&text[cursor..m.start], 0.0, plain.clone());
        }
        if end > m.start {
            job.append(&text[m.start..end], 0.0, hit.clone());
        }
        cursor = end;
    }
    if cursor < limit {
        job.append(&text[cursor..limit], 0.0, plain);
    }
    job
}

#[derive(Default)]
pub struct RegexTester {
    pattern: String,
    flags: Flags,
    text: String,
    replacement: String,
    library: usize,
    error: Option<String>,
    matches: Vec<MatchInfo>,
    truncated: bool,
    replaced: String,
    selected: Option<usize>,
}

impl RegexTester {
    fn refresh(&mut self) {
        if self.pattern.is_empty() {
            self.error = None;
            self.matches.clear();
            self.truncated = false;
            self.replaced.clear();
            return;
        }
        match compile(&self.pattern, self.flags) {
            Ok(re) => {
                self.error = None;
                let analysis = analyse(&re, &self.text);
                self.truncated = analysis.truncated;
                self.matches = analysis.matches;
                self.replaced = re
                    .replace_all(&self.text, self.replacement.as_str())
                    .to_string();
            }
            Err(err) => {
                self.error = Some(err);
                self.matches.clear();
                self.truncated = false;
                self.replaced.clear();
            }
        }
    }

    fn flag_toggle(ui: &mut Ui, on: bool, letter: &str, tooltip: &str) -> bool {
        ui.selectable_label(on, letter)
            .on_hover_text(tooltip)
            .clicked()
    }
}

impl Tool for RegexTester {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "regex-tester",
            "Regex Tester",
            "Test regular expressions with live matches",
            "asterisk",
            Tab::Developer,
        )
        .with_keywords(&["regex", "pattern", "match", "replace"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = theme::palette();
        let mut changed = false;

        // ------------------------------------------------------------ pattern
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "Pattern");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("rx_library")
                        .selected_text("Common patterns")
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for (index, entry) in LIBRARY.iter().enumerate() {
                                if ui
                                    .selectable_value(&mut self.library, index, entry.name)
                                    .clicked()
                                {
                                    self.pattern = entry.pattern.to_string();
                                    self.text = entry.sample.to_string();
                                    self.replacement.clear();
                                    changed = true;
                                }
                            }
                        });
                });
            });
            ui.add_space(4.0);
            let before = self.pattern.clone();
            ui.add(
                egui::TextEdit::singleline(&mut self.pattern)
                    .font(theme::mono(13.0))
                    .hint_text("regular expression")
                    .desired_width(ui.available_width()),
            );
            if self.pattern != before {
                changed = true;
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Flags").color(p.muted));
                let mut flags = self.flags;
                if Self::flag_toggle(ui, flags.i, "i", "Case insensitive") {
                    flags.i = !flags.i;
                }
                if Self::flag_toggle(
                    ui,
                    flags.m,
                    "m",
                    "Multi line: ^ and $ match at line boundaries",
                ) {
                    flags.m = !flags.m;
                }
                if Self::flag_toggle(ui, flags.s, "s", "Dot matches new line") {
                    flags.s = !flags.s;
                }
                if Self::flag_toggle(ui, flags.x, "x", "Ignore whitespace and allow # comments") {
                    flags.x = !flags.x;
                }
                if flags != self.flags {
                    self.flags = flags;
                    changed = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() {
                        self.pattern.clear();
                        self.text.clear();
                        self.replacement.clear();
                        changed = true;
                    }
                    if ui::secondary_button(ui, "Copy pattern").clicked() {
                        if self.pattern.is_empty() {
                            ctx.toasts.warning("There is no pattern to copy");
                        } else {
                            ui::copy_text(ui, self.pattern.clone());
                            ctx.toasts.success("Copied the pattern");
                        }
                    }
                });
            });

            if let Some(err) = &self.error {
                ui.add_space(6.0);
                egui::Frame::none()
                    .fill(p.danger_soft())
                    .stroke(egui::Stroke::new(1.0_f32, p.danger))
                    .rounding(theme::rounding(theme::radius()))
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            crate::icons::show(ui, "alert-circle", 15.0, p.danger);
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("The pattern does not compile")
                                    .font(theme::font(12.0, "semibold"))
                                    .color(p.danger),
                            );
                        });
                        ui.label(RichText::new(err).font(theme::mono(12.0)).color(p.text));
                    });
            }
        });

        // --------------------------------------------------------------- panes
        ui.add_space(6.0);
        let wide = ui.available_width() > 900.0;
        let height = (ui.available_height() - 30.0).max(200.0);

        if wide {
            ui::split_columns(ui, 2, |column, index| match index {
                0 => {
                    ui::card(column, |ui| {
                        ui.horizontal(|ui| {
                            ui::card_title(ui, "Test text");

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui::badge(ui, &format!("{} bytes", self.text.len()), p.muted);
                                },
                            );
                        });

                        ui.add_space(4.0);

                        if ui::code_editor(ui, "rx_text", &mut self.text, height * 0.5).changed() {
                            changed = true;
                        }

                        ui.add_space(8.0);

                        ui::card_title(ui, "Replacement");

                        ui.label(
                            RichText::new("Use $1, ${name} or $$ in the replacement string.")
                                .font(theme::font(12.0, "medium"))
                                .color(p.muted),
                        );

                        let before = self.replacement.clone();

                        ui.add(
                            egui::TextEdit::singleline(&mut self.replacement)
                                .font(theme::mono(13.0))
                                .hint_text("replacement")
                                .desired_width(ui.available_width()),
                        );

                        if self.replacement != before {
                            changed = true;
                        }

                        ui.add_space(6.0);

                        ui.horizontal(|ui| {
                            ui::card_title(ui, "Replace preview");

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui::secondary_button(ui, "Copy").clicked() {
                                        if self.replaced.is_empty() {
                                            ctx.toasts.warning("There is nothing to copy");
                                        } else {
                                            ui::copy_text(ui, self.replaced.clone());

                                            ctx.toasts.success("Copied the replaced text");
                                        }
                                    }
                                },
                            );
                        });

                        let mut view = head(
                            &self.replaced,
                            HIGHLIGHT_LIMIT,
                            "\n... shortened for display, the copy button keeps the whole text ...",
                        );

                        ui::code_editor(ui, "rx_replaced", &mut view, height * 0.3);
                    });
                }

                1 => {
                    ui::card(column, |ui| {
                        self.matches_ui(ui, ctx, height);
                    });
                }

                _ => {}
            });
        } else {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Test text");
                ui.add_space(4.0);
                if ui::code_editor(ui, "rx_text", &mut self.text, height * 0.35).changed() {
                    changed = true;
                }
                ui.add_space(6.0);
                ui::card_title(ui, "Replacement");
                let before = self.replacement.clone();
                ui.add(
                    egui::TextEdit::singleline(&mut self.replacement)
                        .font(theme::mono(13.0))
                        .hint_text("replacement")
                        .desired_width(ui.available_width()),
                );
                if self.replacement != before {
                    changed = true;
                }
            });
            ui.add_space(6.0);
            ui::card(ui, |ui| {
                self.matches_ui(ui, ctx, height * 0.6);
            });
        }

        if changed {
            self.refresh();
        }
    }
}

impl RegexTester {
    fn matches_ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx, height: f32) {
        let p = theme::palette();
        ui.horizontal(|ui| {
            ui::card_title(ui, "Matches");
            ui.add_space(6.0);
            if self.error.is_some() {
                ui::badge(ui, "pattern error", p.danger);
            } else {
                ui::badge(ui, &format!("{} matches", self.matches.len()), p.accent);
            }
            if self.truncated {
                ui::badge(
                    ui,
                    &format!("only the first {MAX_MATCHES} are listed"),
                    p.warning,
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::secondary_button(ui, "Copy matches").clicked() {
                    if self.matches.is_empty() {
                        ctx.toasts.warning("There are no matches to copy");
                    } else {
                        let joined = self
                            .matches
                            .iter()
                            .map(|m| m.text.clone())
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui::copy_text(ui, joined);
                        ctx.toasts.success("Copied the matches");
                    }
                }
            });
        });
        ui.add_space(4.0);

        if self.error.is_none() && self.matches.is_empty() {
            if self.pattern.is_empty() {
                ui::empty_state(
                    ui,
                    "asterisk",
                    "No pattern",
                    "Type a pattern or pick one from Common patterns.",
                );
            } else {
                ui::empty_state(
                    ui,
                    "search",
                    "No matches",
                    "The pattern does not match anything in the test text.",
                );
            }
            return;
        }

        let list_height = (height * 0.45).max(90.0);
        let row_height = 24.0;
        let total = self.matches.len();
        egui::ScrollArea::vertical()
            .id_salt("rx_matches")
            .auto_shrink([false, false])
            .max_height(list_height)
            .show_rows(ui, row_height, total, |ui, range| {
                for index in range {
                    let m = &self.matches[index];
                    let selected = self.selected == Some(index);
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(selected, format!("{index}"))
                            .on_hover_text("Select this match")
                            .clicked()
                        {
                            self.selected = Some(index);
                        }
                        ui.label(
                            RichText::new(format!("{}..{}", m.start, m.end))
                                .font(theme::mono(12.0))
                                .color(p.muted),
                        );
                        ui.label(
                            RichText::new(crate::util::truncate_middle(&m.text, PREVIEW))
                                .font(theme::mono(12.5))
                                .color(p.text),
                        );
                        if !m.groups.is_empty() {
                            let groups = m
                                .groups
                                .iter()
                                .enumerate()
                                .map(|(i, g)| match g {
                                    Some(text) => format!(
                                        "${}={}",
                                        i + 1,
                                        crate::util::truncate_middle(text, 40)
                                    ),
                                    None => format!("${}=<none>", i + 1),
                                })
                                .collect::<Vec<_>>()
                                .join("  ");
                            ui.label(
                                RichText::new(groups)
                                    .font(theme::mono(11.5))
                                    .color(p.accent),
                            );
                        }
                        if !m.named.is_empty() {
                            let named = m
                                .named
                                .iter()
                                .map(|(name, value)| match value {
                                    Some(text) => {
                                        format!("{name}={}", crate::util::truncate_middle(text, 40))
                                    }
                                    None => format!("{name}=<none>"),
                                })
                                .collect::<Vec<_>>()
                                .join("  ");
                            ui.label(
                                RichText::new(named)
                                    .font(theme::mono(11.5))
                                    .color(p.success),
                            );
                        }
                    });
                }
            });

        if let Some(index) = self.selected.filter(|i| *i < total) {
            let m = &self.matches[index];
            ui.add_space(4.0);
            ui::soft_separator(ui);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui::card_title(ui, &format!("Match {index}"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui::icon_button(ui, "copy", "Copy this match").clicked() {
                        ui::copy_text(ui, m.text.clone());
                    }
                });
            });
            ui::kv_row_mono(ui, "Byte range", &format!("{}..{}", m.start, m.end));
            ui::kv_row_mono(ui, "Length", &format!("{} bytes", m.end - m.start));
            ui.label(
                RichText::new(crate::util::truncate_middle(&m.text, 400))
                    .font(theme::mono(12.5))
                    .color(p.text),
            );
            for (i, group) in m.groups.iter().enumerate() {
                let value = group
                    .clone()
                    .unwrap_or_else(|| "<not captured>".to_string());
                ui::kv_row_mono(
                    ui,
                    &format!("Group ${}", i + 1),
                    &crate::util::truncate_middle(&value, PREVIEW),
                );
            }
            for (name, value) in &m.named {
                let value = value
                    .clone()
                    .unwrap_or_else(|| "<not captured>".to_string());
                ui::kv_row_mono(ui, name, &crate::util::truncate_middle(&value, PREVIEW));
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui::card_title(ui, "Highlighted text");
            ui.label(
                RichText::new("byte offsets, first matches only")
                    .font(theme::font(11.0, "medium"))
                    .color(p.faint),
            );
        });
        ui.add_space(2.0);
        let job = highlight_job(&self.text, &self.matches);
        egui::ScrollArea::vertical()
            .id_salt("rx_highlight")
            .auto_shrink([false, false])
            .max_height((height * 0.3).max(70.0))
            .show(ui, |ui| {
                ui.add(egui::Label::new(job).wrap());
            });
        if self.text.len() > HIGHLIGHT_LIMIT {
            ui.label(
                RichText::new("The highlighted view shows the first part of the text only.")
                    .color(p.muted),
            );
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(RegexTester::default()));
}
