//! JSON Formatter tool.
//!
//! Parses JSON on a background thread into an order preserving tree, then
//! formats, minifies, sorts keys, validates and renders a lazily expanded
//! tree view. Parse errors carry a line and a column.

use egui::{Color32, RichText, Ui};
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::registry::Registry;
use crate::theme;
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

/// Number of children rendered before a node asks for "show more".
const MAX_CHILDREN: usize = 200;
/// Characters of output text handed to the editor (the full text is kept for copy and save).
const OUTPUT_VIEW_LIMIT: usize = 120_000;
/// Characters of a scalar shown in the tree before it is shortened.
const VALUE_PREVIEW: usize = 240;
/// Quiet period before an edit triggers a new parse.
const DEBOUNCE: Duration = Duration::from_millis(220);

const SAMPLE: &str = r#"{"tool":"ToolJar","version":1,"offline":true,"tabs":["Dashboard","System","Network","Developer"],"owner":{"name":"Daronely","links":{"github":"https://github.com/Daronely/ToolJar"}},"metrics":{"uptimeSeconds":86400,"loadAverage":[0.42,0.38,0.31],"healthy":null}}"#;

// --------------------------------------------------------------------- model

/// A JSON value that keeps the original key order and number text.
#[derive(Clone, Debug)]
enum Node {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Node>),
    Object(Vec<(String, Node)>),
}

impl<'de> serde::Deserialize<'de> for Node {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(NodeVisitor)
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Node, E> {
        Ok(Node::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Node, E> {
        Ok(Node::Number(v.to_string()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Node, E> {
        Ok(Node::Number(v.to_string()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Node, E> {
        let text = match serde_json::Number::from_f64(v) {
            Some(number) => number.to_string(),
            None => v.to_string(),
        };
        Ok(Node::Number(text))
    }

    fn visit_str<E>(self, v: &str) -> Result<Node, E> {
        Ok(Node::String(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<Node, E> {
        Ok(Node::String(v))
    }

    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }

    fn visit_none<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Node, D::Error>
    where
        D: Deserializer<'de>,
    {
        <Node as Deserialize>::deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Node, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element::<Node>()? {
            items.push(item);
        }
        Ok(Node::Array(items))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Node, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut entries: Vec<(String, Node)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Node>()? {
            entries.push((key, value));
        }
        Ok(Node::Object(entries))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Indent {
    Spaces2,
    Spaces4,
    Tabs,
}

impl Default for Indent {
    fn default() -> Self {
        Indent::Spaces2
    }
}

impl Indent {
    const ALL: [Indent; 3] = [Indent::Spaces2, Indent::Spaces4, Indent::Tabs];

    fn label(self) -> &'static str {
        match self {
            Indent::Spaces2 => "2 spaces",
            Indent::Spaces4 => "4 spaces",
            Indent::Tabs => "Tabs",
        }
    }

    fn text(self) -> &'static str {
        match self {
            Indent::Spaces2 => "  ",
            Indent::Spaces4 => "    ",
            Indent::Tabs => "\t",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Format,
    Minify,
    Validate,
}

impl Default for Action {
    fn default() -> Self {
        Action::Format
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pane {
    Output,
    Tree,
}

impl Default for Pane {
    fn default() -> Self {
        Pane::Output
    }
}

/// Numbers collected while walking the document.
#[derive(Clone, Copy, Debug, Default)]
struct Stats {
    keys: usize,
    nodes: usize,
    depth: usize,
    objects: usize,
    arrays: usize,
    bytes: usize,
}

struct Document {
    node: Node,
    output: String,
    stats: Stats,
}

struct ParseError {
    message: String,
    line: usize,
    column: usize,
    snippet: String,
}

struct ParseOutput {
    action: Action,
    result: Result<Document, ParseError>,
}

type OpenResult = Result<Option<(String, String)>, String>;
type SaveResult = Result<Option<String>, String>;

// ------------------------------------------------------------------- writers

fn write_escaped(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_leaf(out: &mut String, node: &Node) {
    match node {
        Node::Null => out.push_str("null"),
        Node::Bool(true) => out.push_str("true"),
        Node::Bool(false) => out.push_str("false"),
        Node::Number(text) => out.push_str(text),
        Node::String(text) => write_escaped(out, text),
        Node::Array(_) | Node::Object(_) => {}
    }
}

fn write_pretty(out: &mut String, node: &Node, indent: &str, level: usize) {
    match node {
        Node::Object(entries) if !entries.is_empty() => {
            out.push('{');
            let pad = indent.repeat(level + 1);
            for (index, (key, value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&pad);
                write_escaped(out, key);
                out.push_str(": ");
                write_pretty(out, value, indent, level + 1);
            }
            out.push('\n');
            out.push_str(&indent.repeat(level));
            out.push('}');
        }
        Node::Array(items) if !items.is_empty() => {
            out.push('[');
            let pad = indent.repeat(level + 1);
            for (index, value) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&pad);
                write_pretty(out, value, indent, level + 1);
            }
            out.push('\n');
            out.push_str(&indent.repeat(level));
            out.push(']');
        }
        Node::Object(_) => out.push_str("{}"),
        Node::Array(_) => out.push_str("[]"),
        leaf => write_leaf(out, leaf),
    }
}

fn write_minified(out: &mut String, node: &Node) {
    match node {
        Node::Object(entries) => {
            out.push('{');
            for (index, (key, value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_escaped(out, key);
                out.push(':');
                write_minified(out, value);
            }
            out.push('}');
        }
        Node::Array(items) => {
            out.push('[');
            for (index, value) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_minified(out, value);
            }
            out.push(']');
        }
        leaf => write_leaf(out, leaf),
    }
}

fn minified(node: &Node) -> String {
    let mut out = String::new();
    write_minified(&mut out, node);
    out
}

fn sort_node(node: &mut Node) {
    match node {
        Node::Object(entries) => {
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (_, value) in entries.iter_mut() {
                sort_node(value);
            }
        }
        Node::Array(items) => {
            for value in items.iter_mut() {
                sort_node(value);
            }
        }
        _ => {}
    }
}

fn walk(node: &Node, depth: usize, stats: &mut Stats) {
    stats.nodes += 1;
    match node {
        Node::Object(entries) => {
            stats.objects += 1;
            stats.depth = stats.depth.max(depth + 1);
            for (_, value) in entries {
                stats.keys += 1;
                walk(value, depth + 1, stats);
            }
        }
        Node::Array(items) => {
            stats.arrays += 1;
            stats.depth = stats.depth.max(depth + 1);
            for value in items {
                walk(value, depth + 1, stats);
            }
        }
        _ => {}
    }
}

fn parse(input: &str, action: Action, indent: Indent, sort_keys: bool) -> ParseOutput {
    if input.trim().is_empty() {
        return ParseOutput {
            action,
            result: Err(ParseError {
                message: "The input is empty.".to_string(),
                line: 1,
                column: 1,
                snippet: String::new(),
            }),
        };
    }

    let mut node: Node = match serde_json::from_str(input) {
        Ok(node) => node,
        Err(err) => {
            let line = err.line();
            let column = err.column();
            let snippet = input
                .lines()
                .nth(line.saturating_sub(1))
                .map(|l| l.trim_end().to_string())
                .unwrap_or_default();
            return ParseOutput {
                action,
                result: Err(ParseError {
                    message: err.to_string(),
                    line,
                    column,
                    snippet,
                }),
            };
        }
    };

    if sort_keys {
        sort_node(&mut node);
    }

    let mut stats = Stats {
        bytes: input.len(),
        ..Stats::default()
    };
    walk(&node, 0, &mut stats);

    let output = match action {
        Action::Format | Action::Validate => {
            let mut out = String::with_capacity(input.len() + input.len() / 2);
            write_pretty(&mut out, &node, indent.text(), 0);
            out
        }
        Action::Minify => {
            let mut out = String::with_capacity(input.len());
            write_minified(&mut out, &node);
            out
        }
    };

    ParseOutput {
        action,
        result: Ok(Document {
            node,
            output,
            stats,
        }),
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

fn leaf_preview(node: &Node) -> (String, Color32) {
    let p = theme::palette();
    match node {
        Node::Null => ("null".to_string(), p.faint),
        Node::Bool(value) => (value.to_string(), p.warning),
        Node::Number(text) => (crate::util::truncate_middle(text, VALUE_PREVIEW), p.accent),
        Node::String(text) => {
            let mut out = String::with_capacity(text.len().min(VALUE_PREVIEW * 2) + 2);
            write_escaped(
                &mut out,
                &crate::util::truncate_middle(text, VALUE_PREVIEW * 2),
            );
            (crate::util::truncate_middle(&out, VALUE_PREVIEW), p.success)
        }
        Node::Array(_) | Node::Object(_) => (String::new(), p.text),
    }
}

/// Text handed to the clipboard for a node: the raw string for scalars, the
/// compact JSON for containers.
fn copy_value(node: &Node) -> String {
    match node {
        Node::String(text) => text.clone(),
        other => minified(other),
    }
}

// ---------------------------------------------------------------------- tool

#[derive(Default)]
pub struct JsonFormatter {
    input: String,
    output: String,
    indent: Indent,
    sort_keys: bool,
    action: Action,
    pane: Pane,
    document: Option<Arc<Node>>,
    stats: Option<Stats>,
    error: Option<ParseError>,
    source_name: String,
    status: String,
    job: Job<ParseOutput>,
    open_job: Job<OpenResult>,
    save_job: Job<SaveResult>,
    dirty_since: Option<Instant>,
    /// Extra children unlocked per node path.
    shown_more: HashMap<String, usize>,
}

impl JsonFormatter {
    fn mark_dirty(&mut self) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
    }

    fn start_parse(&mut self, ctx: &egui::Context) {
        let input = self.input.clone();
        let action = self.action;
        let indent = self.indent;
        let sort = self.sort_keys;
        self.job = Job::spawn(ctx, move || parse(&input, action, indent, sort));
        self.dirty_since = None;
    }

    fn apply(&mut self, out: ParseOutput, ctx: &mut ToolCtx) {
        match out.result {
            Ok(doc) => {
                self.error = None;
                self.stats = Some(doc.stats);
                self.document = Some(Arc::new(doc.node));
                if out.action != Action::Validate {
                    self.output = doc.output;
                }
                self.status = match out.action {
                    Action::Validate => "The document is valid JSON.".to_string(),
                    Action::Minify => "Minified.".to_string(),
                    Action::Format => "Formatted.".to_string(),
                };
                if out.action == Action::Validate {
                    ctx.toasts.success("Valid JSON");
                }
            }
            Err(err) => {
                self.stats = None;
                self.document = None;
                self.status.clear();
                if out.action == Action::Validate {
                    ctx.toasts.error(format!(
                        "Invalid JSON at line {}, column {}",
                        err.line, err.column
                    ));
                }
                self.error = Some(err);
            }
        }
    }

    fn more_button(&mut self, ui: &mut Ui, path: &str, total: usize, shown: usize) {
        if shown < total {
            let remaining = total - shown;
            if ui::secondary_button(ui, &format!("Show {remaining} more")).clicked() {
                let entry = self.shown_more.entry(path.to_string()).or_insert(0);
                *entry += MAX_CHILDREN;
            }
        }
    }

    fn tree_ui(&mut self, ui: &mut Ui, node: &Node, key: Option<&str>, path: &str, depth: usize) {
        let p = theme::palette();
        let prefix = match key {
            Some(key) => format!("{key}:"),
            None => "root".to_string(),
        };

        match node {
            Node::Object(entries) => {
                let title = format!("{prefix}  {{ {} keys }}", entries.len());
                egui::CollapsingHeader::new(
                    RichText::new(title).color(p.text).font(theme::mono(12.5)),
                )
                .id_salt(path)
                .default_open(depth < 1)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Subtree").color(p.faint));
                        if ui::icon_button(ui, "copy", "Copy this subtree as compact JSON")
                            .clicked()
                        {
                            ui::copy_text(ui, copy_value(node));
                        }
                    });
                    let extra = self.shown_more.get(path).copied().unwrap_or(0);
                    let limit = (MAX_CHILDREN + extra).min(entries.len());
                    for (index, (child_key, child)) in entries.iter().take(limit).enumerate() {
                        let child_path = format!("{path}.{index}");
                        self.tree_ui(ui, child, Some(child_key), &child_path, depth + 1);
                    }
                    self.more_button(ui, path, entries.len(), limit);
                });
            }
            Node::Array(items) => {
                let title = format!("{prefix}  [ {} items ]", items.len());
                egui::CollapsingHeader::new(
                    RichText::new(title).color(p.text).font(theme::mono(12.5)),
                )
                .id_salt(path)
                .default_open(depth < 1)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Subtree").color(p.faint));
                        if ui::icon_button(ui, "copy", "Copy this subtree as compact JSON")
                            .clicked()
                        {
                            ui::copy_text(ui, copy_value(node));
                        }
                    });
                    let extra = self.shown_more.get(path).copied().unwrap_or(0);
                    let limit = (MAX_CHILDREN + extra).min(items.len());
                    for (index, child) in items.iter().take(limit).enumerate() {
                        let child_path = format!("{path}.{index}");
                        let label = format!("[{index}]");
                        self.tree_ui(ui, child, Some(&label), &child_path, depth + 1);
                    }
                    self.more_button(ui, path, items.len(), limit);
                });
            }
            leaf => {
                let (text, color) = leaf_preview(leaf);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{prefix}"))
                            .color(p.muted)
                            .font(theme::mono(12.5)),
                    );
                    ui.label(RichText::new(text).color(color).font(theme::mono(12.5)));
                    if ui::icon_button(ui, "copy", "Copy this value").clicked() {
                        ui::copy_text(ui, copy_value(leaf));
                    }
                });
            }
        }
    }

    fn right_pane(&mut self, ui: &mut Ui, ctx: &mut ToolCtx, height: f32) {
        let p = theme::palette();
        ui.horizontal(|ui| {
            ui::card_title(ui, "Result");
            ui.add_space(8.0);
            let mut pane = self.pane;
            if ui
                .selectable_label(pane == Pane::Output, "Output")
                .clicked()
            {
                pane = Pane::Output;
            }
            if ui.selectable_label(pane == Pane::Tree, "Tree").clicked() {
                pane = Pane::Tree;
            }
            self.pane = pane;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui::secondary_button(ui, "Copy output").clicked() {
                    if self.output.is_empty() {
                        ctx.toasts.warning("There is nothing to copy yet");
                    } else {
                        ui::copy_text(ui, self.output.clone());
                        ctx.toasts.success("Copied the output");
                    }
                }
            });
        });
        ui.add_space(4.0);

        match self.pane {
            Pane::Output => {
                if self.output.is_empty() {
                    ui::empty_state(
                        ui,
                        "braces",
                        "Nothing to show",
                        "Paste JSON on the left, then press Format.",
                    );
                } else {
                    let mut view = head(
                        &self.output,
                        OUTPUT_VIEW_LIMIT,
                        "\n... shortened for display, Copy and Save keep the whole text ...",
                    );
                    ui::code_editor(ui, "json_output", &mut view, (height - 40.0).max(80.0));
                    if self.output.len() > OUTPUT_VIEW_LIMIT {
                        ui.label(
                            RichText::new("The output is shortened for display only.")
                                .color(p.muted),
                        );
                    }
                }
            }
            Pane::Tree => match self.document.clone() {
                Some(document) => {
                    let node = document.as_ref();
                    egui::ScrollArea::vertical()
                        .id_salt("json_tree")
                        .auto_shrink([false, false])
                        .max_height((height - 40.0).max(80.0))
                        .show(ui, |ui| {
                            self.tree_ui(ui, node, None, "r", 0);
                        });
                }
                None => {
                    ui::empty_state(
                        ui,
                        "braces",
                        "No document",
                        "A valid document is needed for the tree view.",
                    );
                }
            },
        }
    }
}

impl Tool for JsonFormatter {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "json-formatter",
            "JSON Formatter",
            "Format, validate and minify JSON",
            "braces",
            Tab::Developer,
        )
        .with_keywords(&["json", "prettify", "minify", "validate"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = theme::palette();

        if let Some(result) = self.open_job.poll() {
            match result {
                Ok(Some((path, text))) => {
                    self.source_name = crate::util::file_name(std::path::Path::new(&path));
                    self.input = text;
                    self.mark_dirty();
                    ctx.toasts.success(format!("Opened {path}"));
                }
                Ok(None) => {}
                Err(err) => ctx.toasts.error(err),
            }
        }
        if let Some(result) = self.save_job.poll() {
            match result {
                Ok(Some(path)) => ctx.toasts.success(format!("Saved {path}")),
                Ok(None) => {}
                Err(err) => ctx.toasts.error(err),
            }
        }
        if let Some(out) = self.job.poll() {
            self.apply(out, ctx);
        }

        // ------------------------------------------------------------ toolbar
        let mut force = false;
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if !self.open_job.is_running() && ui::secondary_button(ui, "Open file").clicked() {
                    let egui = ctx.egui.clone();
                    self.open_job = Job::spawn(&egui, || {
                        let picked = rfd::FileDialog::new()
                            .set_title("Open a JSON file")
                            .add_filter("JSON", &["json", "jsonc"])
                            .add_filter("Text", &["txt", "log"])
                            .pick_file();
                        match picked {
                            None => Ok(None),
                            Some(path) => match std::fs::read_to_string(&path) {
                                Ok(text) => Ok(Some((path.display().to_string(), text))),
                                Err(err) => Err(format!("cannot read {}: {err}", path.display())),
                            },
                        }
                    });
                }

                if ui::secondary_button(ui, "Sample").clicked() {
                    self.input = SAMPLE.to_string();
                    self.source_name.clear();
                    self.mark_dirty();
                }

                if ui::secondary_button(ui, "Clear").clicked() {
                    self.input.clear();
                    self.output.clear();
                    self.document = None;
                    self.stats = None;
                    self.error = None;
                    self.source_name.clear();
                    self.shown_more.clear();
                    self.status.clear();
                    self.dirty_since = None;
                }

                ui.add_space(6.0);
                if ui::primary_button(ui, "Format").clicked() {
                    self.action = Action::Format;
                    force = true;
                }
                if ui::secondary_button(ui, "Minify").clicked() {
                    self.action = Action::Minify;
                    force = true;
                }
                if ui::secondary_button(ui, "Validate").clicked() {
                    self.action = Action::Validate;
                    force = true;
                }

                ui.add_space(6.0);
                egui::ComboBox::from_id_salt("json_indent")
                    .selected_text(self.indent.label())
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for value in Indent::ALL {
                            ui.selectable_value(&mut self.indent, value, value.label());
                        }
                    });

                let mut sort = self.sort_keys;
                if ui.checkbox(&mut sort, "Sort keys").changed() {
                    self.sort_keys = sort;
                    self.mark_dirty();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.save_job.is_running() && ui::secondary_button(ui, "Save").clicked() {
                        if self.output.is_empty() {
                            ctx.toasts.warning("There is nothing to save yet");
                        } else {
                            let text = self.output.clone();
                            let egui = ctx.egui.clone();
                            self.save_job = Job::spawn(&egui, move || {
                                let picked = rfd::FileDialog::new()
                                    .set_title("Save the formatted JSON")
                                    .set_file_name("formatted.json")
                                    .add_filter("JSON", &["json"])
                                    .save_file();
                                match picked {
                                    None => Ok(None),
                                    Some(path) => match std::fs::write(&path, text.as_bytes()) {
                                        Ok(()) => Ok(Some(path.display().to_string())),
                                        Err(err) => {
                                            Err(format!("cannot write {}: {err}", path.display()))
                                        }
                                    },
                                }
                            });
                        }
                    }
                    if ui::secondary_button(ui, "Copy").clicked() {
                        if self.output.is_empty() {
                            ctx.toasts.warning("There is nothing to copy yet");
                        } else {
                            ui::copy_text(ui, self.output.clone());
                            ctx.toasts.success("Copied the output");
                        }
                    }
                });
            });
        });
        if force {
            self.start_parse(ctx.egui);
        }

        // ------------------------------------------------------------- status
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
                            RichText::new(format!(
                                "Invalid JSON at line {}, column {}",
                                err.line, err.column
                            ))
                            .font(theme::font(13.0, "semibold"))
                            .color(p.danger),
                        );
                    });
                    ui.label(RichText::new(&err.message).color(p.text));
                    if !err.snippet.is_empty() {
                        let caret = " ".repeat(err.column.saturating_sub(1).min(400));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(crate::util::truncate_middle(&err.snippet, 300))
                                .font(theme::mono(12.0))
                                .color(p.muted),
                        );
                        ui.label(
                            RichText::new(format!("{caret}^"))
                                .font(theme::mono(12.0))
                                .color(p.danger),
                        );
                    }
                });
        } else if let Some(stats) = self.stats {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui::badge(ui, &format!("Keys {}", stats.keys), p.accent);
                ui::badge(ui, &format!("Depth {}", stats.depth), p.accent);
                ui::badge(ui, &format!("Nodes {}", stats.nodes), p.muted);
                ui::badge(
                    ui,
                    &format!("Size {}", crate::util::format_bytes(stats.bytes as u64)),
                    p.muted,
                );
                ui::badge(ui, &format!("Objects {}", stats.objects), p.muted);
                ui::badge(ui, &format!("Arrays {}", stats.arrays), p.muted);
                if !self.status.is_empty() {
                    ui.label(RichText::new(&self.status).color(p.success));
                }
            });
        }

        if self.job.is_running() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Parsing on a background thread...").color(p.muted));
            });
        }

        // -------------------------------------------------------------- panes
        ui.add_space(6.0);
        let wide = ui.available_width() > 880.0;
        let editor_height = (ui.available_height() - 40.0).max(180.0);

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
                                    if !self.source_name.is_empty() {
                                        ui.label(RichText::new(&self.source_name).color(p.muted));
                                    }

                                    ui::badge(ui, &format!("{} bytes", self.input.len()), p.muted);
                                },
                            );
                        });

                        ui.add_space(4.0);

                        if ui::code_editor(ui, "json_input", &mut self.input, editor_height)
                            .changed()
                        {
                            input_changed = true;
                        }
                    });
                }

                1 => {
                    ui::card(column, |ui| {
                        self.right_pane(ui, ctx, editor_height);
                    });
                }

                _ => {}
            });
        } else {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Input");
                ui.add_space(4.0);
                if ui::code_editor(ui, "json_input", &mut self.input, editor_height * 0.45)
                    .changed()
                {
                    input_changed = true;
                }
            });
            ui.add_space(6.0);
            ui::card(ui, |ui| {
                self.right_pane(ui, ctx, editor_height * 0.55);
            });
        }

        if input_changed {
            self.mark_dirty();
        }

        // ------------------------------------------------- background parsing
        if !self.job.is_running() {
            match self.dirty_since {
                Some(since) if since.elapsed() >= DEBOUNCE => self.start_parse(ctx.egui),
                Some(since) => ctx
                    .egui
                    .request_repaint_after(DEBOUNCE.saturating_sub(since.elapsed())),
                None => {}
            }
        } else if let Some(since) = self.dirty_since {
            ctx.egui
                .request_repaint_after(DEBOUNCE.saturating_sub(since.elapsed()));
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(JsonFormatter::default()));
}
