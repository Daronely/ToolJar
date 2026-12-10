//! Application shell: custom tab bar, tool sidebar, content area, command
//! palette, favourites, status bar and the system tray integration.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align, Color32, Key, Layout, Margin, Modifiers, Rect, RichText, Sense, Ui, Vec2};

use crate::config::AppConfig;
use crate::icons;
use crate::registry::Registry;
use crate::stats::StatsHandle;
use crate::tabs;
use crate::theme::{self, font, mix, palette};
use crate::tool::{Nav, Tab, Toasts, ToolCtx};
use crate::tray::TrayEvent;
use crate::ui;

pub struct ToolJarApp {
    pub config: AppConfig,
    pub registry: Registry,
    pub stats: StatsHandle,
    pub toasts: Toasts,
    pub tab: Tab,
    pub tool_index: Option<usize>,
    pub tool_by_tab: HashMap<Tab, usize>,
    pub search_open: bool,
    pub search_query: String,
    pub search_selected: usize,
    pub favorites_open: bool,
    pub theme_dirty: bool,
    pub overlay_open: bool,
    pub dns: tabs::dashboard::DnsQuickState,
    pub customize_open: bool,
    /// Set when the user really wants to quit (tray menu or disabled tray mode).
    pub quitting: bool,
    /// The window is currently hidden in the notification area.
    pub hidden: bool,
    /// Last observed `run_on_startup` value, so the registry is only touched
    /// when the setting actually changes.
    startup_synced: Option<bool>,
    last_save: Instant,
    pub config_dirty: bool,
    last_snapshot: String,
    last_check: Instant,
}

impl ToolJarApp {
    pub fn new(
        _cc: &eframe::CreationContext<'_>,
        config: AppConfig,
        registry: Registry,
        stats: StatsHandle,
    ) -> Self {
        let mut app = Self {
            config,
            registry,
            stats,
            toasts: Toasts::default(),
            tab: Tab::Dashboard,
            tool_index: None,
            tool_by_tab: HashMap::new(),
            search_open: false,
            search_query: String::new(),
            search_selected: 0,
            favorites_open: false,
            theme_dirty: true,
            overlay_open: false,
            dns: tabs::dashboard::DnsQuickState::default(),
            customize_open: false,
            quitting: false,
            hidden: false,
            startup_synced: None,
            last_save: Instant::now(),
            config_dirty: false,
            last_snapshot: String::new(),
            last_check: Instant::now(),
        };
        app.overlay_open = app.config.overlay.enabled;
        app.sync_startup(false);
        if let Some(id) = app.config.last_tool.clone() {
            app.open_tool(&id);
        }
        app
    }

    /// Open a tool by id, switching to its tab when needed.
    pub fn open_tool(&mut self, id: &str) {
        let Some(index) = self.registry.index_of(id) else { return };
        let tab = self.registry.entries()[index].info.tab;
        self.tab = tab;
        self.tool_index = Some(index);
        self.tool_by_tab.insert(tab, index);
        self.config.note_recent(id);
        self.config.last_tool = Some(id.to_string());
        self.config_dirty = true;
    }

    pub fn open_tab(&mut self, tab: Tab) {
        self.tab = tab;
        if !tab.has_tools() {
            self.tool_index = None;
        } else if let Some(index) = self.tool_by_tab.get(&tab).copied() {
            self.tool_index = Some(index);
        } else {
            self.tool_index = self.registry.by_tab(tab).first().copied();
        }
    }

    fn mark_dirty(&mut self) {
        self.config_dirty = true;
    }

    fn save_config(&mut self) {
        if !self.config_dirty {
            return;
        }
        if let Err(e) = self.config.save() {
            self.toasts.error(format!("Could not save settings: {e}"));
        }
        self.config_dirty = false;
        self.last_save = Instant::now();
    }

    /// Keep the Windows start-up entry in sync with the setting.
    fn sync_startup(&mut self, notify: bool) {
        if self.startup_synced == Some(self.config.run_on_startup) {
            return;
        }
        self.startup_synced = Some(self.config.run_on_startup);
        match crate::startup::set_enabled(self.config.run_on_startup) {
            Ok(()) => {
                if notify {
                    self.toasts.success(if self.config.run_on_startup {
                        "ToolJar will start with Windows"
                    } else {
                        "Start-up entry removed"
                    });
                }
            }
            Err(e) => {
                self.config.run_on_startup = crate::startup::is_enabled();
                self.startup_synced = Some(self.config.run_on_startup);
                if notify {
                    self.toasts.error(format!("Could not update the start-up entry: {e}"));
                }
            }
        }
    }

    // ----------------------------------------------------------------- update

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::K)) {
            self.search_open = !self.search_open;
            self.search_query.clear();
            self.search_selected = 0;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.search_open = false;
            self.favorites_open = false;
        }
    }

    /// React to the tray icon and to the window close button.
    fn handle_window_lifecycle(&mut self, ctx: &egui::Context) {
        let mut show = false;
        for event in crate::tray::poll() {
            match event {
                TrayEvent::Show => show = true,
                TrayEvent::Quit => self.quitting = true,
            }
        }
        if show {
            self.hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            if self.quitting || !self.config.minimize_to_tray || !crate::tray::is_available() {
                self.quitting = true;
            } else {
                // Hide instead of closing; the tray icon brings the window back.
                self.hidden = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
        if self.quitting {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    // ---------------------------------------------------------------- top bar

    fn top_bar(&mut self, ui: &mut Ui) {
        let p = palette();
        let width = ui.available_width();
        let show_brand_text = width > 1180.0;
        let show_tab_labels = width > 1000.0;
        let search_width = if width > 1000.0 {
            190.0
        } else if width > 760.0 {
            140.0
        } else {
            34.0
        };

        ui.horizontal_centered(|ui| {
            // Brand
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            ui.painter().rect_filled(rect, theme::rounding(9), p.accent);
            icons::paint_at(ui, rect.shrink(6.0), "tooljar", p.on_accent);
            if show_brand_text {
                ui.add_space(2.0);
                ui.label(RichText::new("ToolJar").font(font(16.0, "bold")).color(p.text));
            }
            ui.add_space(6.0);

            // Tabs. The strip scrolls horizontally so narrow windows never
            // clip or overlap the buttons on the right.
            egui::ScrollArea::horizontal()
                .id_salt("tab_strip")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        for tab in Tab::MAIN {
                            self.tab_button(ui, tab, show_tab_labels);
                        }
                    });
                });

            // Right side controls
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let settings_resp = ui::icon_button(ui, "settings", "Settings");
                if settings_resp.clicked() {
                    self.open_tab(Tab::Settings);
                }

                let star = ui::icon_button(ui, "star", "Favorites");
                if star.clicked() {
                    self.favorites_open = !self.favorites_open;
                }

                // Search trigger
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(search_width, 28.0), Sense::click());
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                let bg = if resp.hovered() { p.card_hover } else { p.input };
                ui.painter().rect_filled(rect, theme::rounding(theme::radius()), bg);
                ui.painter()
                    .rect_stroke(rect, theme::rounding(theme::radius()), egui::Stroke::new(1.0_f32, p.border));
                if search_width < 60.0 {
                    icons::paint_at(ui, rect.shrink(8.0), "search", p.muted);
                } else {
                    icons::paint_at(
                        ui,
                        Rect::from_min_size(rect.min + Vec2::new(9.0, 6.0), Vec2::splat(16.0)),
                        "search",
                        p.muted,
                    );
                    let hint_room = rect.width() - 40.0;
                    if hint_room > 60.0 {
                        ui.painter().text(
                            rect.min + Vec2::new(32.0, rect.height() / 2.0),
                            egui::Align2::LEFT_CENTER,
                            "Search tools",
                            font(13.0, "medium"),
                            p.muted,
                        );
                        if hint_room > 150.0 {
                            let hint = "Ctrl K";
                            let galley = ui.painter().layout_no_wrap(hint.to_string(), font(11.0, "medium"), p.muted);
                            let hint_rect = Rect::from_min_size(
                                egui::pos2(rect.right() - galley.size().x - 16.0, rect.center().y - 8.0),
                                Vec2::new(galley.size().x + 8.0, 16.0),
                            );
                            ui.painter().rect_filled(hint_rect, theme::rounding(5), p.card);
                            ui.painter().text(
                                hint_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                hint,
                                font(11.0, "medium"),
                                p.muted,
                            );
                        }
                    }
                }
                if resp.clicked() {
                    self.search_open = true;
                    self.search_query.clear();
                    self.search_selected = 0;
                }
                resp.on_hover_text("Search tools (Ctrl+K)");
            });
        });
    }

    fn tab_button(&mut self, ui: &mut Ui, tab: Tab, show_label: bool) {
        let p = palette();
        let label = tab.title();
        let font_id = font(13.0, "semibold");
        let text_width = if show_label {
            ui.painter().layout_no_wrap(label.to_string(), font_id.clone(), p.text).size().x
        } else {
            0.0
        };
        let width = if show_label { text_width + 44.0 } else { 38.0 };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        let active = self.tab == tab;
        let t = ui.ctx().animate_bool(resp.id, active);
        let hovered = resp.hovered();

        let bg = if active {
            mix(p.panel, p.accent, 0.20)
        } else if hovered {
            p.card_hover
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, theme::rounding(theme::radius()), bg);
        }
        if active {
            let underline = Rect::from_min_size(
                egui::pos2(rect.left() + 10.0, rect.bottom() - 2.0),
                Vec2::new((rect.width() - 20.0) * t, 2.0),
            );
            ui.painter().rect_filled(underline, theme::rounding(1), p.accent);
        }

        let color = if active || hovered { p.text } else { p.muted };
        let icon_color = if active { p.accent } else { color };
        if show_label {
            icons::paint_at(
                ui,
                Rect::from_min_size(egui::pos2(rect.left() + 10.0, rect.center().y - 8.0), Vec2::splat(16.0)),
                tab.icon(),
                icon_color,
            );
            ui.painter().text(
                egui::pos2(rect.left() + 32.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                font_id,
                color,
            );
        } else {
            icons::paint_at(ui, rect.shrink(9.0), tab.icon(), icon_color);
        }
        let resp = resp.on_hover_text(label);
        if resp.clicked() {
            self.open_tab(tab);
        }
    }

    // ---------------------------------------------------------------- sidebar

    fn tool_sidebar(&mut self, ui: &mut Ui, tools: &[usize], collapsed: bool) {
        let p = palette();
        ui.add_space(2.0);
        if !collapsed {
            ui.label(RichText::new(self.tab.title().to_uppercase()).font(font(11.0, "semibold")).color(p.faint));
            ui.add_space(4.0);
        }
        for &index in tools {
            let info = self.registry.entries()[index].info;
            let active = self.tool_index == Some(index);
            let height = 34.0;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let hovered = resp.hovered();
            let bg = if active {
                p.accent_soft()
            } else if hovered {
                p.card_hover
            } else {
                Color32::TRANSPARENT
            };
            if bg != Color32::TRANSPARENT {
                ui.painter().rect_filled(rect, theme::rounding(theme::radius()), bg);
            }
            if active {
                let bar = Rect::from_min_size(rect.min + Vec2::new(0.0, 7.0), Vec2::new(3.0, height - 14.0));
                ui.painter().rect_filled(bar, theme::rounding(2), p.accent);
            }
            let color = if active || hovered { p.text } else { p.muted };
            let icon_rect = Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.center().y - 8.0), Vec2::splat(16.0));
            icons::paint_at(ui, icon_rect, info.icon, if active { p.accent } else { color });
            if !collapsed {
                let star = self.config.is_favorite(info.id);
                let text_max = rect.width() - 36.0 - if star { 26.0 } else { 0.0 };
                let galley = ui.painter().layout(
                    info.name.to_string(),
                    font(13.0, if active { "semibold" } else { "medium" }),
                    color,
                    text_max.max(20.0),
                );
                let text_height = galley.size().y;
                ui.painter().galley(
                    egui::pos2(rect.left() + 36.0, rect.center().y - text_height / 2.0),
                    galley,
                    color,
                );
                if star {
                    let star_rect =
                        Rect::from_min_size(egui::pos2(rect.right() - 24.0, rect.center().y - 7.0), Vec2::splat(14.0));
                    icons::paint_at(ui, star_rect, "star", p.gold);
                }
            }
            let resp = if collapsed { resp.on_hover_text(info.name) } else { resp };
            if resp.clicked() {
                self.tool_index = Some(index);
                self.tool_by_tab.insert(self.tab, index);
                self.config.note_recent(info.id);
                self.config.last_tool = Some(info.id.to_string());
                self.mark_dirty();
            }
        }
        ui.add_space(8.0);
    }

    // ---------------------------------------------------------------- content

    fn tool_header(&mut self, ui: &mut Ui, index: usize) {
        let p = palette();
        let info = self.registry.entries()[index].info;
        let favorite = self.config.is_favorite(info.id);
        let pinned = self.config.quick_access.iter().any(|id| id == info.id);

        ui::page_header(ui, info.icon, info.name, info.description, |ui| {
            let pin_resp = ui::icon_button_colored(
                ui,
                "pin",
                if pinned { "Remove from dashboard" } else { "Pin to dashboard" },
                if pinned { Some(p.accent) } else { None },
            );
            if pin_resp.clicked() {
                self.config.toggle_quick_access(info.id);
                self.mark_dirty();
            }
            let star_resp = ui::icon_button_colored(
                ui,
                "star",
                if favorite { "Remove from favorites" } else { "Add to favorites" },
                if favorite { Some(p.gold) } else { None },
            );
            if star_resp.clicked() {
                self.config.toggle_favorite(info.id);
                self.mark_dirty();
            }
        });
    }

    fn body(&mut self, ui: &mut Ui) {
        match self.tab {
            Tab::Dashboard => {
                let mut nav = Nav::default();
                let egui_ctx = ui.ctx().clone();
                let mut ctx = ToolCtx {
                    egui: &egui_ctx,
                    stats: &self.stats,
                    toasts: &mut self.toasts,
                    config: &mut self.config,
                    nav: &mut nav,
                };
                tabs::dashboard::show(ui, &mut ctx, &self.registry, &mut self.dns, &mut self.customize_open);
                self.apply_nav(nav);
            }
            Tab::Settings => {
                let mut changed = false;
                tabs::settings::show(ui, &mut self.config, &mut changed, &mut self.toasts);
                if changed {
                    self.theme_dirty = true;
                    self.mark_dirty();
                }
                self.sync_startup(true);
            }
            tab => {
                let tools = self.registry.by_tab(tab);
                let mut nav = Nav::default();
                let width = ui.available_width();
                let stacked = width < 640.0;
                let collapsed = width < 920.0;

                if stacked {
                    self.tool_chips(ui, &tools);
                }

                let height = ui.available_height();
                ui.horizontal_top(|ui| {
                    if !stacked {
                        let side_width = if collapsed { 52.0 } else { 216.0 };
                        ui.allocate_ui_with_layout(Vec2::new(side_width, height), Layout::top_down(Align::Min), |ui| {
                            ui::scroll_area(ui, ("sidebar", tab.id()), |ui| self.tool_sidebar(ui, &tools, collapsed));
                        });
                        ui.add_space(6.0);
                    }

                    let content_width = ui.available_width();
                    ui.allocate_ui_with_layout(
                        Vec2::new(content_width, height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            if let Some(index) = self.tool_index {
                                self.tool_header(ui, index);
                                let entry = self.registry.entry_mut(index);
                                let egui_ctx = ui.ctx().clone();
                                let mut ctx = ToolCtx {
                                    egui: &egui_ctx,
                                    stats: &self.stats,
                                    toasts: &mut self.toasts,
                                    config: &mut self.config,
                                    nav: &mut nav,
                                };
                                entry.tool.ui(ui, &mut ctx);
                            } else if let Some(&first) = tools.first() {
                                self.tool_index = Some(first);
                            } else {
                                ui::empty_state(ui, "package", "No tools in this tab", "This tab has no tools yet.");
                            }
                        },
                    );
                });
                self.apply_nav(nav);
            }
        }
    }

    fn tool_chips(&mut self, ui: &mut Ui, tools: &[usize]) {
        let p = palette();
        egui::ScrollArea::horizontal()
            .id_salt("tool_chips")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for &index in tools {
                        let info = self.registry.entries()[index].info;
                        let active = self.tool_index == Some(index);
                        let color = if active { p.on_accent } else { p.muted };
                        let galley = ui.painter().layout_no_wrap(info.name.to_string(), font(12.0, "semibold"), color);
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(galley.size().x + 40.0, 28.0), Sense::click());
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let bg = if active { p.accent } else { p.card };
                        ui.painter().rect_filled(rect, theme::rounding(14), bg);
                        icons::paint_at(
                            ui,
                            Rect::from_min_size(egui::pos2(rect.left() + 10.0, rect.center().y - 7.0), Vec2::splat(14.0)),
                            info.icon,
                            if active { p.on_accent } else { p.muted },
                        );
                        ui.painter().text(
                            egui::pos2(rect.left() + 30.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            info.name,
                            font(12.0, "semibold"),
                            color,
                        );
                        if resp.clicked() {
                            self.tool_index = Some(index);
                            self.tool_by_tab.insert(self.tab, index);
                            self.config.note_recent(info.id);
                            self.config.last_tool = Some(info.id.to_string());
                            self.mark_dirty();
                        }
                    }
                });
            });
        ui.add_space(6.0);
    }

    fn apply_nav(&mut self, nav: Nav) {
        if let Some(id) = nav.open_tool {
            self.open_tool(&id);
        }
        if let Some(tab) = nav.open_tab {
            self.open_tab(tab);
        }
        if nav.quit {
            self.quitting = true;
        }
    }

    // -------------------------------------------------------------- palette

    fn search_palette(&mut self, ctx: &egui::Context) {
        if !self.search_open {
            return;
        }
        let p = palette();
        let results = self.registry.search(&self.search_query);
        let mut open: Option<String> = None;

        // Dim the background so the palette stands out.
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("palette_dim"));
        let screen = ctx.screen_rect();
        let dim = ctx.layer_painter(layer);
        dim.rect_filled(screen, theme::rounding(0), Color32::from_black_alpha(120));

        let palette_width = (screen.width() - 40.0).clamp(320.0, 560.0);
        egui::Window::new("search_palette")
            .title_bar(false)
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 90.0))
            .fixed_size(Vec2::new(palette_width, 380.0))
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .rounding(theme::rounding(theme::radius() + 4))
                    .inner_margin(Margin::same(14.0))
                    .shadow(egui::epaint::Shadow {
                        offset: egui::vec2(0.0, 12.0),
                        blur: 36.0,
                        spread: 0.0,
                        color: Color32::from_black_alpha(140),
                    }),
            )
            .show(ctx, |ui| {
                let resp =
                    ui::search_field(ui, &mut self.search_query, "Search tools, tabs and actions", ui.available_width() - 30.0);
                if self.search_query.is_empty() && !resp.has_focus() {
                    resp.request_focus();
                }
                ui.add_space(8.0);

                if results.is_empty() {
                    ui::empty_state(
                        ui,
                        "search",
                        if self.search_query.is_empty() { "Start typing" } else { "No matching tool" },
                        "Try a different keyword",
                    );
                    return;
                }

                let mut selected = self.search_selected.min(results.len() - 1);
                if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                    selected = (selected + 1) % results.len();
                }
                if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                    selected = if selected == 0 { results.len() - 1 } else { selected - 1 };
                }
                self.search_selected = selected;
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    open = Some(self.registry.entries()[results[selected]].info.id.to_string());
                }

                egui::ScrollArea::vertical()
                    .id_salt("palette_results")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (row, &index) in results.iter().enumerate() {
                            let info = self.registry.entries()[index].info;
                            let is_selected = row == selected;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::click());
                            if is_selected || resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    theme::rounding(theme::radius()),
                                    if is_selected { p.accent_soft() } else { p.card_hover },
                                );
                            }
                            icons::paint_at(
                                ui,
                                Rect::from_min_size(egui::pos2(rect.left() + 12.0, rect.center().y - 9.0), Vec2::splat(18.0)),
                                info.icon,
                                if is_selected { p.accent } else { p.muted },
                            );
                            let tab_text = info.tab.title();
                            let tab_galley =
                                ui.painter().layout_no_wrap(tab_text.to_string(), font(11.0, "medium"), p.faint);
                            let text_width = rect.width() - 54.0 - tab_galley.size().x - 12.0;
                            let title = ui.painter().layout(
                                info.name.to_string(),
                                font(13.0, "semibold"),
                                p.text,
                                text_width.max(40.0),
                            );
                            ui.painter().galley(
                                egui::pos2(rect.left() + 42.0, rect.center().y - title.size().y - 1.0),
                                title,
                                p.text,
                            );
                            let desc = ui.painter().layout(
                                info.description.to_string(),
                                font(11.0, "medium"),
                                p.muted,
                                text_width.max(40.0),
                            );
                            ui.painter().galley(
                                egui::pos2(rect.left() + 42.0, rect.center().y + 3.0),
                                desc,
                                p.muted,
                            );
                            ui.painter().galley(
                                egui::pos2(rect.right() - tab_galley.size().x - 12.0, rect.center().y - tab_galley.size().y / 2.0),
                                tab_galley,
                                p.faint,
                            );
                            if resp.clicked() {
                                open = Some(info.id.to_string());
                            }
                        }
                    });
            });

        if let Some(id) = open {
            self.search_open = false;
            self.open_tool(&id);
        }
    }

    fn favorites_window(&mut self, ctx: &egui::Context) {
        if !self.favorites_open {
            return;
        }
        let p = palette();
        let mut open: Option<String> = None;
        let mut close = false;
        egui::Window::new("Favorites")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-16.0, 52.0))
            .frame(
                egui::Frame::none()
                    .fill(p.panel)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .rounding(theme::rounding(theme::radius() + 2))
                    .inner_margin(Margin::same(12.0)),
            )
            .show(ctx, |ui| {
                ui.set_min_width(260.0);
                let favorites: Vec<String> = self.config.favorites.clone();
                if favorites.is_empty() {
                    ui::empty_state(ui, "star", "No favorites yet", "Open a tool and press the star button");
                }
                for id in favorites {
                    let Some(info) = self.registry.info(&id) else { continue };
                    let resp = ui
                        .horizontal(|ui| {
                            icons::show(ui, info.icon, 16.0, p.accent);
                            ui.add_space(4.0);
                            ui.label(RichText::new(info.name).color(p.text));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(info.tab.title()).font(font(11.0, "medium")).color(p.faint));
                            });
                        })
                        .response
                        .interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if resp.clicked() {
                        open = Some(id.clone());
                        close = true;
                    }
                }
            });
        if let Some(id) = open {
            self.open_tool(&id);
        }
        if close {
            self.favorites_open = false;
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let p = palette();
        let snap = self.stats.snapshot();
        let width = ui.available_width();
        ui.horizontal_centered(|ui| {
            let tool_name = self
                .tool_index
                .and_then(|i| self.registry.entries().get(i))
                .map(|e| format!("{}  /  {}", e.info.tab.title(), e.info.name))
                .unwrap_or_else(|| self.tab.title().to_string());
            if width > 520.0 {
                ui.label(RichText::new(tool_name).font(font(11.0, "medium")).color(p.muted));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let item = |ui: &mut Ui, icon: &str, text: String, color: Color32| {
                    ui.horizontal(|ui| {
                        icons::show(ui, icon, 13.0, color);
                        ui.label(RichText::new(text).font(font(11.0, "medium")).color(p.muted));
                    });
                    ui.add_space(10.0);
                };
                ui.label(RichText::new(format!("v{}", env!("CARGO_PKG_VERSION"))).font(font(11.0, "medium")).color(p.faint));
                ui.add_space(10.0);
                item(ui, "cpu", format!("{:.0}%", snap.cpu_usage), p.accent);
                item(ui, "memory-stick", format!("{:.0}%", snap.mem_percent()), p.success);
                if width > 700.0 {
                    item(ui, "arrow-down", crate::util::format_rate(snap.rx_rate), p.warning);
                    item(ui, "arrow-up", crate::util::format_rate(snap.tx_rate), p.warning);
                }
                if let Some(temp) = snap.cpu_temp {
                    item(ui, "thermometer", format!("{temp:.0} °C"), p.danger);
                }
                if width > 980.0 && !snap.host_name.is_empty() {
                    item(ui, "monitor", snap.host_name.clone(), p.faint);
                }
            });
        });
    }
}

impl eframe::App for ToolJarApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::fps::tick();
        if self.theme_dirty {
            theme::apply(ctx, &self.config.theme);
            self.theme_dirty = false;
        }
        self.handle_shortcuts(ctx);
        self.handle_window_lifecycle(ctx);
        if self.toasts.tick() {
            ctx.request_repaint();
        }

        let p = palette();
        let top_frame = egui::Frame::none()
            .fill(p.panel)
            .inner_margin(Margin::symmetric(12.0, 8.0))
            .stroke(egui::Stroke::new(0.0_f32, p.border));
        egui::TopBottomPanel::top("topbar")
            .frame(top_frame)
            .show_separator_line(true)
            .show(ctx, |ui| self.top_bar(ui));

        let bottom_frame = egui::Frame::none()
            .fill(p.panel)
            .inner_margin(Margin::symmetric(12.0, 5.0));
        egui::TopBottomPanel::bottom("statusbar")
            .frame(bottom_frame)
            .show_separator_line(true)
            .show(ctx, |ui| self.status_bar(ui));

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg).inner_margin(Margin::same(14.0)))
            .show(ctx, |ui| self.body(ui));

        self.search_palette(ctx);
        self.favorites_window(ctx);
        self.toasts.ui(ctx);

        if self.overlay_open {
            crate::overlay::show(ctx, &mut self.config.overlay, &self.stats);
        }
        if self.config.fps.enabled {
            crate::fps_overlay::show(ctx, &self.config.fps);
        }

        // Refresh the shell regularly so the status bar stays live.
        ctx.request_repaint_after(Duration::from_millis(1000));

        // Tools may change the configuration at any time, so compare the
        // serialised document every couple of seconds and persist changes.
        if self.last_check.elapsed() > Duration::from_secs(2) {
            self.last_check = Instant::now();
            let snapshot = serde_json::to_string(&self.config).unwrap_or_default();
            if snapshot != self.last_snapshot {
                self.last_snapshot = snapshot;
                self.config_dirty = true;
            }
        }
        if self.config_dirty && self.last_save.elapsed() > Duration::from_secs(2) {
            self.save_config();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_config();
        crate::tray::shutdown();
    }
}
