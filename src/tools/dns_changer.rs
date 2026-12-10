//! DNS Changer: switch between saved resolvers, benchmark them and flush the
//! Windows resolver cache. The heavy lifting lives in `crate::dns`, which
//! elevates a short lived helper process when administrator rights are needed.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use egui::{Align, Layout, RichText, Ui};

use crate::config::DnsProfile;
use crate::dns::{self, Adapter};
use crate::icons;
use crate::theme::{font, mono, palette};
use crate::tool::{Job, Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

pub struct DnsChanger {
    adapters: Vec<Adapter>,
    selected_adapters: BTreeSet<String>,
    last_refresh: Option<Instant>,
    selected_profile: Option<String>,
    editing: Option<DnsProfile>,
    new_profile: DnsProfile,
    show_new: bool,
    results: Vec<(String, Option<f32>)>,
    status: Option<(bool, String)>,
    apply_job: Job<Result<String, String>>,
    reset_job: Job<Result<String, String>>,
    flush_job: Job<Result<String, String>>,
    benchmark_job: Job<Vec<(String, Option<f32>)>>,
    verify_job: Job<Vec<Adapter>>,
}

impl Default for DnsChanger {
    fn default() -> Self {
        Self {
            adapters: Vec::new(),
            selected_adapters: BTreeSet::new(),
            last_refresh: None,
            selected_profile: None,
            editing: None,
            new_profile: DnsProfile {
                id: String::new(),
                name: String::new(),
                primary: String::new(),
                secondary: String::new(),
                notes: String::new(),
                builtin: false,
            },
            show_new: false,
            results: Vec::new(),
            status: None,
            apply_job: Job::default(),
            reset_job: Job::default(),
            flush_job: Job::default(),
            benchmark_job: Job::default(),
            verify_job: Job::default(),
        }
    }
}

impl DnsChanger {
    fn refresh(&mut self) {
        self.adapters = dns::adapters();
        self.last_refresh = Some(Instant::now());
        self.selected_adapters
            .retain(|guid| self.adapters.iter().any(|a| &a.guid == guid));
    }

    fn target_guids(&self) -> Vec<String> {
        self.selected_adapters.iter().cloned().collect()
    }

    fn active_profile<'a>(&self, ctx: &'a ToolCtx) -> Option<&'a DnsProfile> {
        let id = self.selected_profile.as_ref()?;
        ctx.config.dns.profiles.iter().find(|p| &p.id == id)
    }

    fn poll_jobs(&mut self, ctx: &mut ToolCtx) {
        if let Some(result) = self.apply_job.poll() {
            match result {
                Ok(msg) => {
                    self.status = Some((true, format!("{msg}. Verifying...")));
                    ctx.toasts.success(msg);
                    self.verify(ctx);
                }
                Err(e) => {
                    self.status = Some((false, e.clone()));
                    ctx.toasts.error(e);
                }
            }
        }
        if let Some(result) = self.reset_job.poll() {
            match result {
                Ok(msg) => {
                    self.status = Some((true, msg.clone()));
                    ctx.toasts.success(msg);
                    self.verify(ctx);
                }
                Err(e) => {
                    self.status = Some((false, e.clone()));
                    ctx.toasts.error(e);
                }
            }
        }
        if let Some(result) = self.flush_job.poll() {
            match result {
                Ok(msg) => ctx.toasts.success(msg),
                Err(e) => ctx.toasts.error(e),
            }
        }
        if let Some(results) = self.benchmark_job.poll() {
            let answered = results.iter().filter(|(_, ms)| ms.is_some()).count();
            if answered == 0 {
                ctx.toasts
                    .warning("No DNS server answered the latency test");
            } else {
                ctx.toasts
                    .success(format!("Benchmark finished, {answered} server(s) answered"));
            }
            self.results = results;
        }
        if let Some(adapters) = self.verify_job.poll() {
            self.adapters = adapters;
            self.last_refresh = Some(Instant::now());
            let current = dns::current_servers();
            let expected = self.active_profile(ctx).map(|p| p.primary.clone());
            let verified = match expected {
                Some(primary) => current.iter().any(|s| s == &primary),
                None => current.is_empty(),
            };
            if let Some((_, message)) = self.status.clone() {
                let message = message.replace(" Verifying...", "");
                self.status = Some((
                    verified,
                    format!(
                        "{message}{}",
                        if verified {
                            " - active"
                        } else {
                            " - not detected, try running as administrator"
                        }
                    ),
                ));
            }
        }
    }

    fn verify(&mut self, ctx: &mut ToolCtx) {
        let egui_ctx = ctx.egui.clone();
        self.verify_job = Job::spawn(&egui_ctx, dns::adapters);
    }

    fn apply(&mut self, ctx: &mut ToolCtx, profile: DnsProfile) {
        let guids = self.target_guids();
        ctx.config.dns.last_profile = Some(profile.id.clone());
        self.selected_profile = Some(profile.id.clone());
        self.status = Some((true, format!("Applying {}...", profile.name)));
        let egui_ctx = ctx.egui.clone();
        self.apply_job = Job::spawn(&egui_ctx, move || dns::apply_profile(&profile, &guids));
    }

    fn reset(&mut self, ctx: &mut ToolCtx) {
        let guids = self.target_guids();
        self.status = Some((true, "Switching to automatic DNS...".to_string()));
        let egui_ctx = ctx.egui.clone();
        self.reset_job = Job::spawn(&egui_ctx, move || dns::reset_to_automatic(&guids));
    }

    fn benchmark(&mut self, ctx: &mut ToolCtx) {
        let servers: Vec<(String, String)> = ctx
            .config
            .dns
            .profiles
            .iter()
            .map(|p| (p.id.clone(), p.primary.clone()))
            .collect();
        if servers.is_empty() {
            ctx.toasts.warning("No profiles to test");
            return;
        }
        self.results.clear();
        let egui_ctx = ctx.egui.clone();
        self.benchmark_job = Job::spawn(&egui_ctx, move || {
            let addresses: Vec<String> = servers.iter().map(|(_, s)| s.clone()).collect();
            let measured = dns::benchmark(&addresses, 3);
            servers
                .iter()
                .map(|(id, address)| {
                    let ms = measured
                        .iter()
                        .find(|(server, _)| server == address)
                        .and_then(|(_, ms)| *ms);
                    (id.clone(), ms)
                })
                .collect()
        });
    }

    fn best_profile(&self, ctx: &ToolCtx) -> Option<DnsProfile> {
        self.results
            .iter()
            .filter_map(|(id, ms)| ms.map(|ms| (id, ms)))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .and_then(|(id, _)| {
                ctx.config
                    .dns
                    .profiles
                    .iter()
                    .find(|p| &p.id == id)
                    .cloned()
            })
    }

    // ------------------------------------------------------------------- UI

    fn status_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "network", 16.0, p.accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Current configuration")
                        .font(font(14.0, "semibold"))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let servers = dns::current_servers();
                    ui::badge(
                        ui,
                        if servers.is_empty() {
                            "Automatic (DHCP)"
                        } else {
                            "Custom DNS"
                        },
                        if servers.is_empty() {
                            p.muted
                        } else {
                            p.success
                        },
                    );
                    if dns::is_elevated() {
                        ui::badge(ui, "Administrator", p.accent);
                    }
                });
            });
            ui.add_space(8.0);

            let servers = dns::current_servers();
            if servers.is_empty() {
                ui.label(
                    RichText::new("DNS is provided by your router or DHCP server.").color(p.muted),
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    for server in &servers {
                        ui.label(RichText::new(server).font(mono(13.0)).color(p.text));
                        ui.add_space(6.0);
                    }
                });
            }

            if let Some((ok, message)) = &self.status {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    icons::show(
                        ui,
                        if *ok { "circle-check" } else { "alert-circle" },
                        14.0,
                        if *ok { p.success } else { p.danger },
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(message)
                            .font(font(12.0, "medium"))
                            .color(if *ok { p.success } else { p.danger }),
                    );
                });
            }

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                let busy = self.apply_job.is_running() || self.reset_job.is_running();
                let active = self.active_profile(ctx).cloned();
                let label = match &active {
                    Some(profile) => format!("Connect to {}", profile.name),
                    None => "Connect".to_string(),
                };
                if ui::primary_button(ui, &label).clicked() && !busy {
                    match active {
                        Some(profile) => self.apply(ctx, profile),
                        None => ctx.toasts.warning("Select a profile first"),
                    }
                }
                ui.add_space(6.0);
                if ui::secondary_button(ui, "Automatic (DHCP)").clicked() && !busy {
                    self.reset(ctx);
                }
                ui.add_space(6.0);
                let flushing = self.flush_job.is_running();
                if ui::secondary_button(
                    ui,
                    if flushing {
                        "Flushing..."
                    } else {
                        "Flush DNS cache"
                    },
                )
                .clicked()
                    && !flushing
                {
                    let egui_ctx = ctx.egui.clone();
                    self.flush_job = Job::spawn(&egui_ctx, dns::flush);
                }
                ui.add_space(6.0);
                if ui::secondary_button(ui, "Refresh").clicked() {
                    self.refresh();
                }
            });
        });
    }

    fn profiles_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "bookmark", 16.0, p.accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Saved profiles")
                        .font(font(14.0, "semibold"))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui::secondary_button(ui, "New profile").clicked() {
                        self.show_new = !self.show_new;
                    }
                });
            });
            ui.add_space(8.0);

            if self.show_new {
                self.new_profile_form(ui, ctx);
                ui.add_space(8.0);
            }

            let profiles = ctx.config.dns.profiles.clone();
            let mut to_delete: Option<String> = None;
            let mut to_edit: Option<String> = None;
            let mut to_apply: Option<DnsProfile> = None;

            for profile in &profiles {
                let selected = self.selected_profile.as_deref() == Some(profile.id.as_str());
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 56.0),
                    egui::Sense::click(),
                );
                if selected || resp.hovered() {
                    ui.painter().rect_filled(
                        rect,
                        crate::theme::rounding(crate::theme::radius()),
                        if selected {
                            p.accent_soft()
                        } else {
                            p.card_hover
                        },
                    );
                }
                icons::paint_at(
                    ui,
                    egui::Rect::from_min_size(
                        egui::pos2(rect.left() + 12.0, rect.center().y - 8.0),
                        egui::vec2(16.0, 16.0),
                    ),
                    "server",
                    if selected { p.accent } else { p.muted },
                );
                ui.painter().text(
                    egui::pos2(rect.left() + 36.0, rect.center().y - 8.0),
                    egui::Align2::LEFT_CENTER,
                    &profile.name,
                    font(13.0, "semibold"),
                    p.text,
                );
                let addresses = if profile.secondary.trim().is_empty() {
                    profile.primary.clone()
                } else {
                    format!("{}, {}", profile.primary, profile.secondary)
                };
                ui.painter().text(
                    egui::pos2(rect.left() + 36.0, rect.center().y + 10.0),
                    egui::Align2::LEFT_CENTER,
                    addresses,
                    mono(11.0),
                    p.muted,
                );

                // Row actions
                let mut x = rect.right() - 30.0;
                let mut action = |ui: &mut Ui, icon: &str, tooltip: &str| -> bool {
                    let button_rect = egui::Rect::from_min_size(
                        egui::pos2(x, rect.center().y - 14.0),
                        egui::vec2(28.0, 28.0),
                    );
                    x -= 30.0;
                    let response = ui.interact(
                        button_rect,
                        egui::Id::new((profile.id.as_str(), icon)),
                        egui::Sense::click(),
                    );
                    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if response.hovered() {
                        ui.painter().rect_filled(
                            button_rect,
                            crate::theme::rounding(6),
                            p.card_hover,
                        );
                    }
                    icons::paint_at(
                        ui,
                        button_rect.shrink(7.0),
                        icon,
                        if response.hovered() { p.text } else { p.muted },
                    );
                    response.on_hover_text(tooltip).clicked()
                };
                if !profile.builtin && action(ui, "trash", "Delete profile") {
                    to_delete = Some(profile.id.clone());
                }
                if action(ui, "pencil", "Edit profile") {
                    to_edit = Some(profile.id.clone());
                }
                if action(ui, "zap", "Connect now") {
                    to_apply = Some(profile.clone());
                }
                if resp.clicked() {
                    self.selected_profile = Some(profile.id.clone());
                }
                ui.add_space(4.0);
            }

            if let Some(id) = to_delete {
                ctx.config.dns.profiles.retain(|p| p.id != id);
                ctx.toasts.success("Profile deleted");
            }
            if let Some(id) = to_edit {
                self.editing = ctx.config.dns.profiles.iter().find(|p| p.id == id).cloned();
            }
            if let Some(profile) = to_apply {
                self.apply(ctx, profile);
            }

            if let Some(mut draft) = self.editing.clone() {
                ui.add_space(6.0);
                ui::soft_separator(ui);
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Edit profile")
                        .font(font(12.0, "semibold"))
                        .color(p.muted),
                );
                ui.add_space(4.0);
                profile_fields(ui, &mut draft);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui::primary_button(ui, "Save").clicked() {
                        if draft.name.trim().is_empty() || draft.primary.trim().is_empty() {
                            ctx.toasts.warning("Name and primary server are required");
                        } else if let Some(slot) = ctx
                            .config
                            .dns
                            .profiles
                            .iter_mut()
                            .find(|p| p.id == draft.id)
                        {
                            *slot = draft.clone();
                            self.editing = None;
                            ctx.toasts.success("Profile updated");
                        }
                    }
                    if ui::secondary_button(ui, "Cancel").clicked() {
                        self.editing = None;
                    }
                });
            }
        });
    }

    fn new_profile_form(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        egui::Frame::none()
            .fill(p.input)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(crate::theme::rounding(crate::theme::radius()))
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("New profile")
                        .font(font(12.0, "semibold"))
                        .color(p.muted),
                );
                ui.add_space(4.0);
                profile_fields(ui, &mut self.new_profile);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui::primary_button(ui, "Add profile").clicked() {
                        let draft = self.new_profile.clone();
                        if draft.name.trim().is_empty() || draft.primary.trim().is_empty() {
                            ctx.toasts.warning("Name and primary server are required");
                        } else if draft.primary.parse::<std::net::IpAddr>().is_err() {
                            ctx.toasts
                                .warning("Primary server must be a valid IP address");
                        } else {
                            let id = format!(
                                "custom-{}",
                                draft
                                    .name
                                    .to_lowercase()
                                    .replace(' ', "-")
                                    .chars()
                                    .filter(|c| c.is_alphanumeric() || *c == '-')
                                    .collect::<String>()
                            );
                            let mut profile = draft;
                            profile.id = id;
                            profile.builtin = false;
                            ctx.config.dns.profiles.push(profile);
                            self.new_profile = DnsProfile {
                                id: String::new(),
                                name: String::new(),
                                primary: String::new(),
                                secondary: String::new(),
                                notes: String::new(),
                                builtin: false,
                            };
                            self.show_new = false;
                            ctx.toasts.success("Profile added");
                        }
                    }
                    if ui::secondary_button(ui, "Cancel").clicked() {
                        self.show_new = false;
                    }
                });
            });
    }

    fn adapters_card(&mut self, ui: &mut Ui) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "cable", 16.0, p.accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Adapters")
                        .font(font(14.0, "semibold"))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new("none selected = every connected adapter")
                            .font(font(11.0, "medium"))
                            .color(p.faint),
                    );
                });
            });
            ui.add_space(8.0);

            if self.adapters.is_empty() {
                ui::empty_state(
                    ui,
                    "cable",
                    "No adapters found",
                    "Refresh to read the network configuration",
                );
                return;
            }

            for adapter in self.adapters.clone() {
                let mut selected = self.selected_adapters.contains(&adapter.guid);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut selected, "").changed() {
                        if selected {
                            self.selected_adapters.insert(adapter.guid.clone());
                        } else {
                            self.selected_adapters.remove(&adapter.guid);
                        }
                    }
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&adapter.name).color(p.text));
                            ui::badge(
                                ui,
                                if adapter.connected {
                                    "connected"
                                } else {
                                    "offline"
                                },
                                if adapter.connected {
                                    p.success
                                } else {
                                    p.faint
                                },
                            );
                        });
                        let servers = if adapter.servers.is_empty() {
                            "automatic".to_string()
                        } else {
                            adapter.servers.join(", ")
                        };
                        ui.label(RichText::new(servers).font(mono(11.0)).color(p.muted));
                        let source = if adapter.dhcp {
                            "DNS from DHCP"
                        } else {
                            "static DNS"
                        };
                        let addresses = if adapter.addresses.is_empty() {
                            "no address".to_string()
                        } else {
                            adapter.addresses.join(", ")
                        };
                        ui.label(
                            RichText::new(format!("{source}  -  {addresses}"))
                                .font(font(11.0, "medium"))
                                .color(p.faint),
                        );
                    });
                });
                ui.add_space(4.0);
            }
        });
    }

    fn benchmark_card(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        let p = palette();
        ui::card(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "gauge", 16.0, p.accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Latency benchmark")
                        .font(font(14.0, "semibold"))
                        .color(p.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let running = self.benchmark_job.is_running();
                    if ui::primary_button(
                        ui,
                        if running {
                            "Testing..."
                        } else {
                            "Test all profiles"
                        },
                    )
                    .clicked()
                        && !running
                    {
                        self.benchmark(ctx);
                    }
                });
            });
            ui.label(
                RichText::new("Each profile is probed three times with ICMP, falling back to a TCP handshake on port 53.")
                    .font(font(12.0, "medium"))
                    .color(p.muted),
            );
            ui.add_space(8.0);

            if self.results.is_empty() {
                ui.label(
                    RichText::new("Run the test to find the fastest resolver for your connection.")
                        .color(p.faint),
                );
                return;
            }

            let best = self
                .results
                .iter()
                .filter_map(|(id, ms)| ms.map(|ms| (id.clone(), ms)))
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(id, _)| id);

            let mut rows: Vec<(String, Option<f32>)> = self.results.clone();
            rows.sort_by(|a, b| {
                let left = a.1.unwrap_or(f32::MAX);
                let right = b.1.unwrap_or(f32::MAX);
                left.partial_cmp(&right)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            for (id, ms) in rows {
                let Some(profile) = ctx.config.dns.profiles.iter().find(|p| p.id == id) else {
                    continue;
                };
                let is_best = best.as_deref() == Some(id.as_str());
                ui.horizontal(|ui| {
                    icons::show(
                        ui,
                        if is_best { "zap" } else { "server" },
                        14.0,
                        if is_best { p.success } else { p.muted },
                    );
                    ui.add_space(2.0);
                    ui.label(RichText::new(&profile.name).color(p.text));
                    ui.label(
                        RichText::new(&profile.primary)
                            .font(mono(11.0))
                            .color(p.muted),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| match ms {
                        Some(ms) => {
                            ui.label(
                                RichText::new(format!("{ms:.0} ms"))
                                    .font(font(13.0, "semibold"))
                                    .color(if is_best { p.success } else { p.text }),
                            );
                            let fraction = (ms / 250.0).clamp(0.02, 1.0);
                            ui.add_sized(egui::vec2(70.0, 6.0), egui::Label::new(""));
                            ui::progress_bar(
                                ui,
                                fraction,
                                if is_best { p.success } else { p.accent },
                            );
                        }
                        None => {
                            ui.label(RichText::new("no answer").color(p.danger));
                        }
                    });
                });
                ui.add_space(4.0);
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if let Some(profile) = self.best_profile(ctx) {
                    if ui::primary_button(ui, &format!("Use fastest ({})", profile.name)).clicked()
                    {
                        self.apply(ctx, profile);
                    }
                }
                if ui::secondary_button(ui, "Clear").clicked() {
                    self.results.clear();
                }
            });
        });
    }
}

fn profile_fields(ui: &mut Ui, profile: &mut DnsProfile) {
    let p = palette();
    let field = |ui: &mut Ui, label: &str, value: &mut String, hint: &str| {
        ui.horizontal(|ui| {
            ui.add_sized(
                egui::vec2(90.0, 22.0),
                egui::Label::new(
                    RichText::new(label)
                        .font(font(12.0, "medium"))
                        .color(p.muted),
                ),
            );
            ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(ui.available_width()),
            );
        });
    };
    field(ui, "Name", &mut profile.name, "My resolver");
    field(ui, "Primary", &mut profile.primary, "1.1.1.1");
    field(
        ui,
        "Secondary",
        &mut profile.secondary,
        "1.0.0.1 (optional)",
    );
    field(ui, "Notes", &mut profile.notes, "Short description");
}

impl Tool for DnsChanger {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "dns-changer",
            "DNS Changer",
            "Switch, benchmark and flush DNS servers",
            "network",
            Tab::Network,
        )
        .with_keywords(&[
            "dns",
            "nameserver",
            "flush",
            "shecan",
            "cloudflare",
            "google dns",
        ])
    }

    fn ui(&mut self, ui: &mut Ui, ctx: &mut ToolCtx) {
        if self
            .last_refresh
            .map(|t| t.elapsed() > Duration::from_secs(3))
            .unwrap_or(true)
        {
            self.refresh();
        }
        self.poll_jobs(ctx);

        ui::scroll_area(ui, "dns_changer_scroll", |ui| {
            self.status_card(ui, ctx);
            ui.add_space(12.0);

            let wide = ui.available_width() > 860.0;
            if wide {
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        self.profiles_card(column, ctx);
                    }

                    1 => {
                        self.adapters_card(column);

                        column.add_space(12.0);

                        self.benchmark_card(column, ctx);
                    }

                    _ => {}
                });
            } else {
                self.profiles_card(ui, ctx);
                ui.add_space(12.0);
                self.adapters_card(ui);
                ui.add_space(12.0);
                self.benchmark_card(ui, ctx);
            }
            ui.add_space(12.0);
        });
    }
}

pub fn register(registry: &mut crate::registry::Registry) {
    registry.register(Box::new(DnsChanger::default()));
}
