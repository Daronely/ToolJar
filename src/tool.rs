//! Core tool abstraction.
//!
//! Every tool in ToolJar is an independent module that implements [`Tool`].
//! Tools own their state, draw themselves inside the content area and can
//! talk back to the application through [`ToolCtx`].

use egui::Ui;
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::config::AppConfig;
use crate::stats::StatsHandle;

/// The main navigation tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tab {
    Dashboard,
    System,
    Network,
    Files,
    Developer,
    Gaming,
    More,
    Settings,
}

impl Tab {
    /// The main tabs, in display order.
    pub const MAIN: [Tab; 7] = [
        Tab::Dashboard,
        Tab::System,
        Tab::Network,
        Tab::Files,
        Tab::Developer,
        Tab::Gaming,
        Tab::More,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::System => "System",
            Tab::Network => "Network",
            Tab::Files => "Files",
            Tab::Developer => "Developer",
            Tab::Gaming => "Gaming",
            Tab::More => "More",
            Tab::Settings => "Settings",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Tab::Dashboard => "layout-dashboard",
            Tab::System => "cpu",
            Tab::Network => "globe",
            Tab::Files => "folder",
            Tab::Developer => "code",
            Tab::Gaming => "gamepad",
            Tab::More => "ellipsis",
            Tab::Settings => "settings",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Tab::Dashboard => "dashboard",
            Tab::System => "system",
            Tab::Network => "network",
            Tab::Files => "files",
            Tab::Developer => "developer",
            Tab::Gaming => "gaming",
            Tab::More => "more",
            Tab::Settings => "settings",
        }
    }

    /// True for tabs that show a tool sidebar instead of a single page.
    pub fn has_tools(self) -> bool {
        !matches!(self, Tab::Dashboard | Tab::Settings)
    }
}

/// Static description of a tool.
#[derive(Clone, Copy, Debug)]
pub struct ToolInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub tab: Tab,
    /// Extra search terms for the command palette.
    pub keywords: &'static [&'static str],
}

impl ToolInfo {
    pub const fn new(id: &'static str, name: &'static str, description: &'static str, icon: &'static str, tab: Tab) -> Self {
        Self { id, name, description, icon, tab, keywords: &[] }
    }

    pub const fn with_keywords(mut self, keywords: &'static [&'static str]) -> Self {
        self.keywords = keywords;
        self
    }
}

/// A tool implementation.
pub trait Tool {
    fn info(&self) -> ToolInfo;
    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx);
}

/// Navigation requests raised by a tool and handled by the app shell.
#[derive(Default)]
pub struct Nav {
    /// Tool id to open.
    pub open_tool: Option<String>,
    /// Tab to switch to.
    pub open_tab: Option<Tab>,
}

/// Everything a tool may need from the application shell.
pub struct ToolCtx<'a> {
    pub egui: &'a egui::Context,
    pub stats: &'a StatsHandle,
    pub toasts: &'a mut Toasts,
    pub config: &'a mut AppConfig,
    pub nav: &'a mut Nav,
}

/// Kind of a toast notification.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    kind: ToastKind,
    message: String,
    born: Instant,
    ttl: Duration,
}

/// Queue of transient notifications rendered by the app shell.
#[derive(Default)]
pub struct Toasts {
    items: Vec<Toast>,
}

impl Toasts {
    pub fn push(&mut self, kind: ToastKind, message: impl Into<String>) {
        let message = message.into();
        if message.trim().is_empty() {
            return;
        }
        self.items.push(Toast { kind, message, born: Instant::now(), ttl: Duration::from_secs(4) });
        if self.items.len() > 6 {
            self.items.remove(0);
        }
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.push(ToastKind::Info, message);
    }
    pub fn success(&mut self, message: impl Into<String>) {
        self.push(ToastKind::Success, message);
    }
    pub fn warning(&mut self, message: impl Into<String>) {
        self.push(ToastKind::Warning, message);
    }
    pub fn error(&mut self, message: impl Into<String>) {
        self.push(ToastKind::Error, message);
    }

    /// Drop expired toasts; returns true when something changed.
    pub fn tick(&mut self) -> bool {
        let before = self.items.len();
        let now = Instant::now();
        self.items.retain(|t| now.duration_since(t.born) < t.ttl);
        before != self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Render the stack in the bottom-right corner.
    pub fn ui(&self, ctx: &egui::Context) {
        if self.items.is_empty() {
            return;
        }
        let p = crate::theme::palette();
        let now = Instant::now();
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-18.0, -18.0))
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    for toast in self.items.iter().rev() {
                        let age = now.duration_since(toast.born).as_secs_f32();
                        let fade = ((toast.ttl.as_secs_f32() - age) / 0.4).clamp(0.0, 1.0);
                        let (icon, color) = match toast.kind {
                            ToastKind::Info => ("info", p.accent),
                            ToastKind::Success => ("circle-check", p.success),
                            ToastKind::Warning => ("alert-triangle", p.warning),
                            ToastKind::Error => ("alert-circle", p.danger),
                        };
                        let text_color = crate::theme::mix(p.text, p.card, 1.0 - fade);
                        egui::Frame::none()
                            .fill(crate::theme::mix(p.card, p.bg, 1.0 - fade))
                            .stroke(egui::Stroke::new(1.0_f32, crate::theme::mix(p.border, color, 0.45)))
                            .rounding(crate::theme::rounding(10))
                            .inner_margin(egui::Margin::symmetric(12.0, 9.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    crate::icons::show(ui, icon, 16.0, color);
                                    ui.add_space(2.0);
                                    ui.label(egui::RichText::new(&toast.message).color(text_color));
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
            });
    }
}

/// A background job producing a single value.
///
/// Tools use this to keep the UI responsive: spawn the work on a thread and
/// poll it every frame.
pub struct Job<T> {
    rx: Option<mpsc::Receiver<T>>,
    done: bool,
}

impl<T: Send + 'static> Job<T> {
    /// Run `f` on a background thread.
    pub fn spawn(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let value = f();
            let _ = tx.send(value);
            ctx.request_repaint();
        });
        Self { rx: Some(rx), done: false }
    }

    /// Take the result if the job finished.
    pub fn poll(&mut self) -> Option<T> {
        if self.done {
            return None;
        }
        let rx = self.rx.as_ref()?;
        match rx.try_recv() {
            Ok(v) => {
                self.done = true;
                self.rx = None;
                Some(v)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.done = true;
                self.rx = None;
                None
            }
        }
    }

    pub fn is_running(&self) -> bool {
        !self.done
    }

    pub fn cancel(&mut self) {
        self.done = true;
        self.rx = None;
    }
}

impl<T> Default for Job<T> {
    fn default() -> Self {
        Self { rx: None, done: true }
    }
}

/// A stream of values produced by a background thread.
pub struct Channel<T> {
    rx: mpsc::Receiver<T>,
    finished: bool,
}

impl<T: Send + 'static> Channel<T> {
    /// Create a channel plus a sender that can be moved into a thread.
    pub fn new() -> (mpsc::Sender<T>, Self) {
        let (tx, rx) = mpsc::channel();
        (tx, Self { rx, finished: false })
    }

    /// Collect every value that arrived since the last call.
    pub fn drain(&mut self) -> Vec<T> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(v) => out.push(v),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.finished = true;
                    break;
                }
            }
        }
        out
    }

    /// True once the sender was dropped and every value was drained.
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}
