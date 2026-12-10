//! Password Generator tool.
//!
//! Builds random passwords from selectable character classes or passphrases
//! from a built in word list. Entropy and a strength rating are shown for
//! every result. Nothing is stored outside the running application.

use egui::{Align, Layout, RichText, Sense, Ui};
use rand::seq::SliceRandom;
use rand::Rng;

use crate::icons;
use crate::registry::Registry;
use crate::theme::{self, font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";
const SYMBOLS: &str = "!@#$%^&*()-_=+[]{}<>?/";
/// Characters that are easy to confuse with each other.
const AMBIGUOUS: &str = "0O1lI|";
const HISTORY_LIMIT: usize = 20;

const SEPARATORS: [(&str, &str); 5] = [
    ("Dash", "-"),
    ("Underscore", "_"),
    ("Dot", "."),
    ("Space", " "),
    ("None", ""),
];

/// Word list used by the passphrase mode.
const WORDS: &[&str] = &[
    "able", "about", "above", "acid", "acorn", "across", "action", "active", "actor", "adapt",
    "admit", "adopt", "adult", "after", "again", "agent", "agree", "ahead", "alarm", "album",
    "alert", "alive", "allow", "alone", "along", "alpha", "altar", "among", "anchor", "anger",
    "angle", "animal", "ankle", "answer", "antenna", "apple", "april", "apron", "arcade", "arch",
    "area", "arena", "argue", "arise", "armor", "array", "arrow", "artist", "aspect", "asset",
    "atlas", "atom", "attic", "author", "autumn", "avenue", "awake", "award", "aware", "away",
    "axis", "badge", "baker", "balance", "balcony", "ballad", "bamboo", "banana", "banner",
    "barrel", "basic", "basil", "basin", "basket", "batch", "beach", "beacon", "beam", "bean",
    "beard", "beast", "beauty", "become", "before", "begin", "behind", "being", "belief", "bench",
    "berry", "beyond", "bicycle", "binary", "bird", "birth", "biscuit", "bishop", "bitter",
    "black", "blade", "blanket", "blast", "blaze", "blend", "bless", "blind", "blink", "block",
    "blossom", "blue", "board", "boat", "bold", "bolt", "bonus", "border", "bottle", "bounce",
    "bound", "bracket", "brain", "brake", "branch", "brass", "brave", "bread", "breeze", "brick",
    "bridge", "brief", "bright", "bring", "broad", "bronze", "brook", "brush", "bubble", "bucket",
    "budget", "buffer", "build", "bundle", "burden", "burger", "burst", "cabin", "cable", "cactus",
    "camera", "camp", "canal", "candle", "candy", "canyon", "canvas", "carbon", "cargo", "carpet",
    "carrot", "castle", "casual", "cattle", "cave", "cedar", "cellar", "cement", "census",
    "center", "chain", "chair", "chalk", "chance", "change", "chapter", "charge", "charm", "chart",
    "chase", "cheese", "cherry", "chess", "chief", "child", "chime", "choice", "chorus", "chrome",
    "cider", "cinema", "circle", "citrus", "civic", "clarity", "classic", "clay", "clever",
    "cliff", "climate", "clock", "closet", "cloud", "clover", "cluster", "coast", "cobalt",
    "cocoa", "coffee", "column", "comet", "comfort", "comic", "common", "compass", "copper",
    "coral", "corner", "cotton", "county", "courage", "cousin", "cradle", "crane", "crater",
    "crayon", "cream", "credit", "creek", "crisp", "crystal", "cubic",
];

pub struct PasswordGenerator {
    length: usize,
    lower: bool,
    upper: bool,
    digits: bool,
    symbols: bool,
    exclude_ambiguous: bool,
    exclude: String,
    passphrase: bool,
    words: usize,
    separator: String,
    capitalize: bool,
    current: String,
    entropy: f64,
    pool_size: usize,
    error: Option<String>,
    history: Vec<String>,
    last_key: String,
    confirm_clear: ui::Confirm,
}

impl Default for PasswordGenerator {
    fn default() -> Self {
        let mut tool = Self {
            length: 20,
            lower: true,
            upper: true,
            digits: true,
            symbols: true,
            exclude_ambiguous: false,
            exclude: String::new(),
            passphrase: false,
            words: 4,
            separator: "-".to_string(),
            capitalize: false,
            current: String::new(),
            entropy: 0.0,
            pool_size: 0,
            error: None,
            history: Vec::new(),
            last_key: String::new(),
            confirm_clear: ui::Confirm::new(
                "Clear history",
                "Remove every password from the history?",
            )
            .with_yes("Clear"),
        };
        tool.generate();
        tool.last_key = tool.key();
        tool.push_history();
        tool
    }
}

impl PasswordGenerator {
    fn key(&self) -> String {
        format!(
            "{}\u{1}{}{}{}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
            self.length,
            self.lower,
            self.upper,
            self.digits,
            self.symbols,
            self.exclude_ambiguous,
            self.exclude,
            self.passphrase,
            self.words,
            self.separator,
            self.capitalize
        )
    }

    fn usable(source: &str, exclude_ambiguous: bool, exclude: &str) -> Vec<char> {
        source
            .chars()
            .filter(|c| !exclude.contains(*c))
            .filter(|c| !(exclude_ambiguous && AMBIGUOUS.contains(*c)))
            .collect()
    }

    fn generate(&mut self) {
        self.error = None;
        self.pool_size = 0;
        self.entropy = 0.0;
        let mut rng = rand::thread_rng();

        if self.passphrase {
            let count = self.words.clamp(2, 12);
            let mut parts: Vec<String> = Vec::with_capacity(count);
            for _ in 0..count {
                let word = WORDS[rng.gen_range(0..WORDS.len())];
                if self.capitalize {
                    let mut chars = word.chars();
                    let first = chars.next().unwrap_or('a').to_ascii_uppercase();
                    parts.push(format!("{first}{}", chars.as_str()));
                } else {
                    parts.push(word.to_string());
                }
            }
            self.current = parts.join(&self.separator);
            self.pool_size = WORDS.len();
            self.entropy = count as f64 * (WORDS.len() as f64).log2();
            return;
        }

        let exclude = self.exclude.clone();
        let mut classes: Vec<(&str, Vec<char>)> = Vec::new();
        if self.lower {
            classes.push((
                "lowercase",
                Self::usable(LOWER, self.exclude_ambiguous, &exclude),
            ));
        }
        if self.upper {
            classes.push((
                "uppercase",
                Self::usable(UPPER, self.exclude_ambiguous, &exclude),
            ));
        }
        if self.digits {
            classes.push((
                "digits",
                Self::usable(DIGITS, self.exclude_ambiguous, &exclude),
            ));
        }
        if self.symbols {
            classes.push((
                "symbols",
                Self::usable(SYMBOLS, self.exclude_ambiguous, &exclude),
            ));
        }

        if classes.is_empty() {
            self.current.clear();
            self.error = Some("Enable at least one character class.".to_string());
            return;
        }
        if let Some((name, _)) = classes.iter().find(|(_, chars)| chars.is_empty()) {
            self.current.clear();
            self.error = Some(format!(
                "No {name} characters are left after the exclusions."
            ));
            return;
        }

        let length = self.length.clamp(4, 64);
        if length < classes.len() {
            self.current.clear();
            self.error = Some(format!(
                "Use a length of at least {} to include every class.",
                classes.len()
            ));
            return;
        }

        let pool: Vec<char> = classes
            .iter()
            .flat_map(|(_, chars)| chars.iter().copied())
            .collect();
        let mut chars: Vec<char> = Vec::with_capacity(length);
        for (_, class) in &classes {
            chars.push(class[rng.gen_range(0..class.len())]);
        }
        while chars.len() < length {
            chars.push(pool[rng.gen_range(0..pool.len())]);
        }
        chars.shuffle(&mut rng);

        self.current = chars.into_iter().collect();
        self.pool_size = pool.len();
        self.entropy = length as f64 * (pool.len() as f64).log2();
    }

    fn push_history(&mut self) {
        if self.current.is_empty() {
            return;
        }
        if self
            .history
            .first()
            .map(|first| first == &self.current)
            .unwrap_or(false)
        {
            return;
        }
        self.history.retain(|item| item != &self.current);
        self.history.insert(0, self.current.clone());
        self.history.truncate(HISTORY_LIMIT);
    }

    fn strength(&self) -> (&'static str, f32, egui::Color32) {
        let p = palette();
        let bits = self.entropy;
        if bits < 28.0 {
            ("Very weak", (bits / 100.0) as f32, p.danger)
        } else if bits < 36.0 {
            ("Weak", (bits / 100.0) as f32, p.danger)
        } else if bits < 60.0 {
            ("Fair", (bits / 100.0) as f32, p.warning)
        } else if bits < 80.0 {
            ("Strong", (bits / 100.0) as f32, p.success)
        } else {
            ("Very strong", (bits / 100.0).min(1.0) as f32, p.success)
        }
    }

    fn settings_card(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Mode");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.passphrase, false, "Characters");
                ui.selectable_value(&mut self.passphrase, true, "Passphrase");
            });
            ui.add_space(6.0);

            if self.passphrase {
                ui::section_label(ui, "Words");
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.words, 2..=12).suffix(" words"));
                    ui.label(
                        RichText::new(format!("{} words in the list", WORDS.len()))
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                });
                ui::section_label(ui, "Separator");
                ui.horizontal_wrapped(|ui| {
                    for (label, value) in SEPARATORS.iter() {
                        ui.selectable_value(&mut self.separator, value.to_string(), *label);
                    }
                });
                ui.add_space(4.0);
                ui::switch_row(
                    ui,
                    "Capitalize words",
                    "Start every word with an upper case letter",
                    &mut self.capitalize,
                );
            } else {
                ui::section_label(ui, "Length");
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.length, 4..=64).suffix(" characters"));
                    ui.label(
                        RichText::new(format!("Pool of {} characters", self.pool_size))
                            .font(font(12.0, "medium"))
                            .color(p.muted),
                    );
                });
                ui::section_label(ui, "Character classes");
                let rows: [(&str, &str, &mut bool); 4] = [
                    ("Lowercase", "a to z", &mut self.lower),
                    ("Uppercase", "A to Z", &mut self.upper),
                    ("Digits", "0 to 9", &mut self.digits),
                    ("Symbols", "!@#$ and friends", &mut self.symbols),
                ];
                for (label, description, value) in rows {
                    ui::switch_row(ui, label, description, value);
                }
                ui::section_label(ui, "Exclusions");
                ui::switch_row(
                    ui,
                    "Exclude ambiguous characters",
                    "Skip 0, O, 1, l, I and |",
                    &mut self.exclude_ambiguous,
                );
                ui.add_space(4.0);
                ui::labeled_input(
                    ui,
                    "Exclude specific characters",
                    &mut self.exclude,
                    "For example: abc123",
                );
            }

            if let Some(error) = &self.error {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    icons::show(ui, "alert-circle", 15.0, p.danger);
                    ui.label(RichText::new(error).color(p.danger));
                });
            }
        });
    }

    fn result_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui::card_title(ui, "Result");
            ui.add_space(6.0);
            egui::Frame::none()
                .fill(p.input)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(theme::rounding(theme::radius()))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&self.current)
                                .font(theme::mono(16.0))
                                .color(p.text),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap)
                        .selectable(true),
                    );
                });
            ui.add_space(8.0);

            let (label, fraction, color) = self.strength();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{:.1} bits of entropy", self.entropy)).color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui::badge(ui, label, color);
                });
            });
            ui.add_space(4.0);
            ui::progress_bar(ui, fraction, color);
            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                if ui::primary_button_icon(ui, "refresh-cw", "Regenerate").clicked() {
                    self.generate();
                    self.last_key = self.key();
                    self.push_history();
                }
                if ui::secondary_button(ui, "Copy").clicked() && !self.current.is_empty() {
                    ui::copy_text(ui, self.current.clone());
                    ctx.toasts.success("Password copied to the clipboard");
                }
            });
        });
    }

    fn history_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui::card_title(ui, "History");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "Clear").clicked() && !self.history.is_empty() {
                        if ctx.config.confirm_destructive {
                            self.confirm_clear.open = true;
                        } else {
                            self.history.clear();
                        }
                    }
                });
            });
            ui.add_space(4.0);
            if self.history.is_empty() {
                ui.label(RichText::new("Generated passwords appear here.").color(p.muted));
                return;
            }
            let mut copy: Option<String> = None;
            for (index, item) in self.history.iter().enumerate() {
                ui.horizontal(|ui| {
                    let label = ui.add(
                        egui::Label::new(RichText::new(item).font(theme::mono(12.0)).color(p.text))
                            .sense(Sense::click())
                            .truncate(),
                    );
                    if label.clicked() {
                        copy = Some(item.clone());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui::copy_button(ui, item).clicked() {
                            copy = Some(item.clone());
                        }
                    });
                });
                if index + 1 < self.history.len() {
                    ui::soft_separator(ui);
                }
            }
            if let Some(text) = copy {
                ui::copy_text(ui, text);
                ctx.toasts.success("Password copied to the clipboard");
            }
        });
    }
}

impl Tool for PasswordGenerator {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "password-generator",
            "Password Generator",
            "Generate strong passwords and passphrases",
            "key",
            Tab::More,
        )
        .with_keywords(&["password", "passphrase", "random", "entropy"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let key = self.key();
        if key != self.last_key {
            self.last_key = key;
            self.generate();
        }

        let mut confirmed = false;
        self.confirm_clear.show(ctx.egui, || confirmed = true);
        if confirmed {
            self.history.clear();
        }

        ui::scroll_area(ui, "password_generator", |ui| {
            if ui.available_width() > 700.0 {
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        self.settings_card(column);
                    }

                    1 => {
                        self.result_card(column, ctx);
                    }

                    _ => {}
                });
            } else {
                self.settings_card(ui);
                self.result_card(ui, ctx);
            }
            ui.add_space(10.0);
            self.history_card(ui, ctx);
        });
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(PasswordGenerator::default()));
}
