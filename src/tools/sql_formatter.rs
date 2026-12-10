//! SQL Formatter tool.
//!
//! Formats or minifies SQL with sqlformat. Options cover the indent width,
//! uppercase keywords and the dialect, which controls how quoted identifiers
//! are written. Input that cannot be tokenised (unbalanced quotes, brackets or
//! parentheses) is reported instead of being formatted.

use egui::{RichText, Ui};
use sqlformat::{FormatOptions, Indent as SqlIndent, QueryParams};
use std::time::{Duration, Instant};

use crate::registry::Registry;
use crate::theme;
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

const DEBOUNCE: Duration = Duration::from_millis(200);
const OUTPUT_VIEW_LIMIT: usize = 120_000;

const SAMPLE: &str = "select o.id, o.created_at, c.name as customer_name, sum(i.quantity * i.unit_price) as total from orders o inner join customers c on c.id = o.customer_id left join order_items i on i.order_id = o.id where o.created_at >= '2024-01-01' and c.country in ('DE','FR','NL') group by o.id, o.created_at, c.name having sum(i.quantity * i.unit_price) > 100 order by total desc limit 25;";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Format,
    Minify,
}

impl Default for Mode {
    fn default() -> Self {
        Mode::Format
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IndentChoice {
    Spaces2,
    Spaces4,
    Spaces8,
    Tabs,
}

impl Default for IndentChoice {
    fn default() -> Self {
        IndentChoice::Spaces2
    }
}

impl IndentChoice {
    const ALL: [IndentChoice; 4] = [
        IndentChoice::Spaces2,
        IndentChoice::Spaces4,
        IndentChoice::Spaces8,
        IndentChoice::Tabs,
    ];

    fn label(self) -> &'static str {
        match self {
            IndentChoice::Spaces2 => "2 spaces",
            IndentChoice::Spaces4 => "4 spaces",
            IndentChoice::Spaces8 => "8 spaces",
            IndentChoice::Tabs => "Tabs",
        }
    }

    fn to_sql(self) -> SqlIndent {
        match self {
            IndentChoice::Spaces2 => SqlIndent::Spaces(2),
            IndentChoice::Spaces4 => SqlIndent::Spaces(4),
            IndentChoice::Spaces8 => SqlIndent::Spaces(8),
            IndentChoice::Tabs => SqlIndent::Tabs,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dialect {
    Generic,
    Postgres,
    MySql,
    Sqlite,
    SqlServer,
    Oracle,
}

impl Default for Dialect {
    fn default() -> Self {
        Dialect::Generic
    }
}

impl Dialect {
    const ALL: [Dialect; 6] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::SqlServer,
        Dialect::Oracle,
    ];

    fn label(self) -> &'static str {
        match self {
            Dialect::Generic => "Generic SQL",
            Dialect::Postgres => "PostgreSQL",
            Dialect::MySql => "MySQL",
            Dialect::Sqlite => "SQLite",
            Dialect::SqlServer => "SQL Server",
            Dialect::Oracle => "Oracle",
        }
    }

    fn note(self) -> &'static str {
        match self {
            Dialect::Generic | Dialect::Postgres | Dialect::Sqlite | Dialect::Oracle => {
                "Quoted identifiers are written with double quotes."
            }
            Dialect::MySql => "Quoted identifiers are written with backticks.",
            Dialect::SqlServer => "Quoted identifiers are written with square brackets.",
        }
    }

    fn open(self) -> char {
        match self {
            Dialect::MySql => '`',
            Dialect::SqlServer => '[',
            _ => '"',
        }
    }

    fn close(self) -> char {
        match self {
            Dialect::MySql => '`',
            Dialect::SqlServer => ']',
            _ => '"',
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    SideBySide,
    Tabbed,
}

impl Default for View {
    fn default() -> Self {
        View::SideBySide
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pane {
    Input,
    Output,
}

impl Default for Pane {
    fn default() -> Self {
        Pane::Input
    }
}

/// Walks the statement, checking that quotes, brackets, comments and
/// parentheses are balanced. With `collect` it also produces the minified text.
fn scan(input: &str, collect: bool) -> Result<String, String> {
    let mut out = String::with_capacity(if collect { input.len() } else { 0 });
    let mut depth: i64 = 0;
    let mut pending_space = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' | '"' | '`' => {
                if pending_space && collect {
                    out.push(' ');
                }
                pending_space = false;
                let closing = ch;
                out.push(ch);
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if collect {
                        out.push(inner);
                    }
                    if inner == closing {
                        if chars.peek() == Some(&closing) {
                            if let Some(doubled) = chars.next() {
                                if collect {
                                    out.push(doubled);
                                }
                            }
                        } else {
                            closed = true;
                            break;
                        }
                    }
                }
                if !closed {
                    return Err(format!("unterminated {closing} quoted text"));
                }
            }
            '[' => {
                if pending_space && collect {
                    out.push(' ');
                }
                pending_space = false;
                out.push('[');
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if collect {
                        out.push(inner);
                    }
                    if inner == ']' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err("unterminated [ identifier".to_string());
                }
            }
            '-' if chars.peek() == Some(&'-') => {
                for inner in chars.by_ref() {
                    if inner == '\n' {
                        break;
                    }
                }
                pending_space = true;
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut closed = false;
                let mut previous = '\0';
                while let Some(inner) = chars.next() {
                    if previous == '*' && inner == '/' {
                        closed = true;
                        break;
                    }
                    previous = inner;
                }
                if !closed {
                    return Err("unterminated /* comment".to_string());
                }
                pending_space = true;
            }
            '(' => {
                if pending_space && collect {
                    out.push(' ');
                }
                pending_space = false;
                depth += 1;
                if collect {
                    out.push('(');
                }
            }
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(
                        "a closing parenthesis has no matching opening parenthesis".to_string()
                    );
                }
                pending_space = false;
                if collect {
                    out.push(')');
                }
            }
            c if c.is_whitespace() => {
                pending_space = true;
            }
            c => {
                if pending_space && collect && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                if collect {
                    out.push(c);
                }
            }
        }
    }

    if depth != 0 {
        return Err(format!("{depth} parenthesis are not closed"));
    }
    Ok(out)
}

/// Rewrites quoted identifiers into the quote style of the dialect.
fn convert_quotes(input: &str, dialect: Dialect) -> String {
    let target_open = dialect.open();
    let target_close = dialect.close();
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                out.push('\'');
                while let Some(inner) = chars.next() {
                    out.push(inner);
                    if inner == '\'' {
                        if chars.peek() == Some(&'\'') {
                            if let Some(doubled) = chars.next() {
                                out.push(doubled);
                            }
                        } else {
                            break;
                        }
                    }
                }
            }
            '"' | '`' | '[' => {
                let closing = match ch {
                    '"' => '"',
                    '`' => '`',
                    _ => ']',
                };
                let mut name = String::new();
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == closing {
                        if chars.peek() == Some(&closing) && ch != '[' {
                            if let Some(doubled) = chars.next() {
                                name.push(doubled);
                            }
                            continue;
                        }
                        closed = true;
                        break;
                    }
                    name.push(inner);
                }
                if !closed {
                    out.push(ch);
                    out.push_str(&name);
                    continue;
                }
                out.push(target_open);
                out.push_str(&name);
                out.push(target_close);
            }
            '-' if chars.peek() == Some(&'-') => {
                out.push('-');
                while let Some(inner) = chars.next() {
                    out.push(inner);
                    if inner == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                out.push('/');
                out.push('*');
                let mut previous = '\0';
                while let Some(inner) = chars.next() {
                    out.push(inner);
                    if previous == '*' && inner == '/' {
                        break;
                    }
                    previous = inner;
                }
            }
            other => out.push(other),
        }
    }
    out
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

fn process(
    input: &str,
    mode: Mode,
    indent: IndentChoice,
    uppercase: bool,
    dialect: Dialect,
) -> Result<String, String> {
    if input.trim().is_empty() {
        return Err("The input is empty.".to_string());
    }
    match mode {
        Mode::Minify => {
            let minified = scan(input, true)?;
            if minified.is_empty() {
                return Err("Nothing was left after removing comments and whitespace.".to_string());
            }
            Ok(minified)
        }
        Mode::Format => {
            scan(input, false)?;
            let converted = convert_quotes(input, dialect);
            let options = FormatOptions {
                indent: indent.to_sql(),
                uppercase,
                lines_between_queries: 1,
            };
            Ok(sqlformat::format(&converted, &QueryParams::None, options))
        }
    }
}

type SaveResult = Result<Option<String>, String>;

#[derive(Default)]
pub struct SqlFormatter {
    input: String,
    output: String,
    mode: Mode,
    indent: IndentChoice,
    uppercase: bool,
    dialect: Dialect,
    view: View,
    pane: Pane,
    error: Option<String>,
    job: Job<Result<String, String>>,
    save_job: Job<SaveResult>,
    dirty_since: Option<Instant>,
}

impl SqlFormatter {
    fn mark_dirty(&mut self) {
        if self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        let input = self.input.clone();
        let mode = self.mode;
        let indent = self.indent;
        let uppercase = self.uppercase;
        let dialect = self.dialect;
        self.job = Job::spawn(ctx, move || {
            process(&input, mode, indent, uppercase, dialect)
        });
        self.dirty_since = None;
    }
}

impl Tool for SqlFormatter {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "sql-formatter",
            "SQL Formatter",
            "Pretty print and minify SQL queries",
            "database",
            Tab::Developer,
        )
        .with_keywords(&["sql", "query", "prettify"])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = theme::palette();

        if let Some(result) = self.job.poll() {
            match result {
                Ok(text) => {
                    self.error = None;
                    self.output = text;
                }
                Err(err) => {
                    self.error = Some(err);
                    self.output.clear();
                }
            }
        }
        if let Some(result) = self.save_job.poll() {
            match result {
                Ok(Some(path)) => ctx.toasts.success(format!("Saved {path}")),
                Ok(None) => {}
                Err(err) => ctx.toasts.error(err),
            }
        }

        // ------------------------------------------------------------ toolbar
        let mut force = false;
        ui::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui::primary_button(ui, "Format").clicked() {
                    self.mode = Mode::Format;
                    force = true;
                }
                if ui::secondary_button(ui, "Minify").clicked() {
                    self.mode = Mode::Minify;
                    force = true;
                }
                if ui::secondary_button(ui, "Sample query").clicked() {
                    self.input = SAMPLE.to_string();
                    self.mode = Mode::Format;
                    force = true;
                }
                if ui::secondary_button(ui, "Clear").clicked() {
                    self.input.clear();
                    self.output.clear();
                    self.error = None;
                    self.dirty_since = None;
                }

                ui.add_space(6.0);
                egui::ComboBox::from_id_salt("sql_indent")
                    .selected_text(self.indent.label())
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for value in IndentChoice::ALL {
                            ui.selectable_value(&mut self.indent, value, value.label());
                        }
                    });
                egui::ComboBox::from_id_salt("sql_dialect")
                    .selected_text(self.dialect.label())
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for value in Dialect::ALL {
                            ui.selectable_value(&mut self.dialect, value, value.label());
                        }
                    });

                let mut uppercase = self.uppercase;
                if ui.checkbox(&mut uppercase, "Uppercase keywords").changed() {
                    self.uppercase = uppercase;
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
                                    .set_title("Save the SQL")
                                    .set_file_name("query.sql")
                                    .add_filter("SQL", &["sql"])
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
                    let mut view = self.view;
                    if ui
                        .selectable_label(view == View::SideBySide, "Side by side")
                        .clicked()
                    {
                        view = View::SideBySide;
                    }
                    if ui
                        .selectable_label(view == View::Tabbed, "Tabbed")
                        .clicked()
                    {
                        view = View::Tabbed;
                    }
                    self.view = view;
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(self.dialect.note())
                    .font(theme::font(12.0, "medium"))
                    .color(p.muted),
            );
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
                            RichText::new("The input could not be formatted")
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
                ui.label(RichText::new("Formatting on a background thread...").color(p.muted));
            });
        }

        // -------------------------------------------------------------- panes
        ui.add_space(6.0);
        let height = (ui.available_height() - 30.0).max(180.0);
        let mut input_changed = false;

        match self.view {
            View::SideBySide => {
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        ui::card(column, |ui| {
                            ui.horizontal(|ui| {
                                ui::card_title(ui, "Input");

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui::badge(
                                            ui,
                                            &format!("{} bytes", self.input.len()),
                                            p.muted,
                                        );
                                    },
                                );
                            });

                            ui.add_space(4.0);

                            if ui::code_editor(ui, "sql_input", &mut self.input, height).changed() {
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
                                        ui::badge(
                                            ui,
                                            &format!("{} bytes", self.output.len()),
                                            p.muted,
                                        );
                                    },
                                );
                            });

                            ui.add_space(4.0);

                            if self.output.is_empty() {
                                ui::empty_state(
                                    ui,
                                    "database",
                                    "Nothing to show",
                                    "Write SQL on the left, then press Format.",
                                );
                            } else {
                                let mut view = head(

                                                    &self.output,

                                                    OUTPUT_VIEW_LIMIT,

                                                    "\n... shortened for display, Copy and Save keep the whole text ...",

                                                );

                                ui::code_editor(ui, "sql_output", &mut view, height);
                            }
                        });
                    }

                    _ => {}
                });
            }
            View::Tabbed => {
                ui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut pane = self.pane;
                        if ui.selectable_label(pane == Pane::Input, "Input").clicked() {
                            pane = Pane::Input;
                        }
                        if ui
                            .selectable_label(pane == Pane::Output, "Output")
                            .clicked()
                        {
                            pane = Pane::Output;
                        }
                        self.pane = pane;
                    });
                    ui.add_space(4.0);
                    match self.pane {
                        Pane::Input => {
                            if ui::code_editor(ui, "sql_input", &mut self.input, height).changed() {
                                input_changed = true;
                            }
                        }
                        Pane::Output => {
                            if self.output.is_empty() {
                                ui::empty_state(
                                    ui,
                                    "database",
                                    "Nothing to show",
                                    "Switch to Input, write SQL and press Format.",
                                );
                            } else {
                                let mut view = head(
                                    &self.output,
                                    OUTPUT_VIEW_LIMIT,
                                    "\n... shortened for display, Copy and Save keep the whole text ...",
                                );
                                ui::code_editor(ui, "sql_output", &mut view, height);
                            }
                        }
                    }
                });
            }
        }

        if input_changed {
            self.mark_dirty();
        }

        // ------------------------------------------------- background formatting
        if !self.job.is_running() {
            match self.dirty_since {
                Some(since) if since.elapsed() >= DEBOUNCE => self.start(ctx.egui),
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
    registry.register(Box::new(SqlFormatter::default()));
}
