use crate::config::{AppConfig, ControlAlgorithm, ProfileId};
use crate::startup::set_run_at_startup;
use crate::telemetry::{BackendMode, PowerSource, TelemetrySnapshot};
use crate::tray::{AppTray, TrayAction};
use crate::worker::{WorkerCommand, WorkerHandle};
use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, RichText, Stroke, Vec2};
use egui_plot::{HLine, Line, Plot, PlotPoints};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

// --- Obsidian Design Tokens ---
const BG_BASE: Color32 = Color32::from_rgb(11, 14, 20);
const BG_CARD: Color32 = Color32::from_rgb(19, 24, 35);
const BG_ELEVATED: Color32 = Color32::from_rgb(27, 34, 48);
const BORDER: Color32 = Color32::from_rgb(38, 47, 66);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 242, 249);
const TEXT_MUTED: Color32 = Color32::from_rgb(138, 152, 174);
const TEXT_DIM: Color32 = Color32::from_rgb(98, 112, 134);

const ACCENT_GREEN: Color32 = Color32::from_rgb(34, 197, 94);
const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_ORANGE: Color32 = Color32::from_rgb(249, 115, 22);
const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const ACCENT_ROSE: Color32 = Color32::from_rgb(244, 63, 94);
const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
const ACCENT_VIOLET: Color32 = Color32::from_rgb(167, 139, 250);
const ACCENT_EMERALD: Color32 = Color32::from_rgb(52, 211, 153);
const ACCENT_BLUE: Color32 = Color32::from_rgb(59, 130, 246);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Settings,
    Diagnostics,
}

#[derive(Debug, Clone, Copy)]
struct PlotToggles {
    hotspot: bool,
    core: bool,
    cpu_tctl: bool,
    power_limit: bool,
    socket_draw: bool,
}

impl Default for PlotToggles {
    fn default() -> Self {
        Self {
            hotspot: true,
            core: true,
            cpu_tctl: true,
            power_limit: true,
            socket_draw: true,
        }
    }
}

pub struct ThermalApp {
    config: AppConfig,
    config_path: PathBuf,
    worker: WorkerHandle,
    snapshot: TelemetrySnapshot,
    paused: bool,
    active_tab: Tab,
    plot_toggles: PlotToggles,
    tray: Option<AppTray>,
    allow_close: bool,
    _hidden_to_tray: bool,
    cli_mock: bool,
    is_elevated: bool,
    pending_apply: bool,
    applied_once: bool,
    last_tray_update: Instant,
    toast: Option<(String, Instant, bool)>,
}

impl ThermalApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: AppConfig,
        config_path: PathBuf,
        worker: WorkerHandle,
        tray: Option<AppTray>,
        cli_mock: bool,
    ) -> Self {
        apply_obsidian_theme(&cc.egui_ctx);
        let paused = !config.start_active;
        let is_mock = cli_mock || config.mock_mode;
        let hidden_to_tray = config.start_minimized && tray.is_some();
        if hidden_to_tray {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        Self {
            config,
            config_path,
            worker,
            snapshot: TelemetrySnapshot::initial(is_mock),
            paused,
            active_tab: Tab::Dashboard,
            plot_toggles: PlotToggles::default(),
            tray,
            allow_close: false,
            _hidden_to_tray: hidden_to_tray,
            cli_mock,
            is_elevated: crate::win_hooks::is_elevated(),
            pending_apply: false,
            applied_once: !paused,
            last_tray_update: Instant::now(),
            toast: None,
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), Instant::now(), is_error));
    }

    fn save_and_push_config(&mut self) {
        self.config.sanitize();
        if let Err(e) = self.config.save_to(&self.config_path) {
            self.set_toast(format!("Save failed: {e}"), true);
        }
        let mut worker_cfg = self.config.clone();
        if self.cli_mock {
            worker_cfg.mock_mode = true;
        }
        self.worker.send(WorkerCommand::UpdateConfig(worker_cfg));
    }

    fn apply_now(&mut self) {
        self.config.sanitize();
        if let Err(e) = self.config.save_to(&self.config_path) {
            self.set_toast(format!("Save failed: {e}"), true);
        }
        let mut worker_cfg = self.config.clone();
        if self.cli_mock {
            worker_cfg.mock_mode = true;
        }
        self.paused = false;
        self.pending_apply = false;
        self.applied_once = true;
        let prof = self.config.active_profile_settings();
        self.worker.send(WorkerCommand::ApplyNow(worker_cfg));
        self.set_toast(
            format!(
                "Applied {}: {:.0}°C target • {}–{}W",
                self.config.active_profile.label(),
                prof.target_hotspot_c,
                prof.min_power_w,
                prof.max_power_w
            ),
            false,
        );
    }

    fn select_profile(&mut self, id: ProfileId) {
        self.config.active_profile = id;
        self.pending_apply = false;
        self.applied_once = true;
        self.paused = false;
        self.config.sanitize();
        let _ = self.config.save_to(&self.config_path);
        let mut worker_cfg = self.config.clone();
        if self.cli_mock {
            worker_cfg.mock_mode = true;
        }
        self.worker.send(WorkerCommand::ApplyNow(worker_cfg));
        self.set_toast(format!("Profile: {}", id.label()), false);
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.worker.send(WorkerCommand::SetPaused(self.paused));
        self.set_toast(
            if self.paused {
                "Paused — defaults restored"
            } else {
                "Thermostat resumed"
            },
            false,
        );
    }

    fn mode_color(mode: BackendMode) -> Color32 {
        match mode {
            BackendMode::ActiveSmu => ACCENT_GREEN,
            BackendMode::CppcFallback => ACCENT_AMBER,
            BackendMode::ThermalEmergency => ACCENT_RED,
            BackendMode::Paused => TEXT_MUTED,
            BackendMode::Initializing => ACCENT_CYAN,
            BackendMode::Degraded => ACCENT_ROSE,
        }
    }

    fn temp_color(temp: Option<f64>, target: f64) -> Color32 {
        match temp {
            None => TEXT_MUTED,
            Some(t) if t >= target + 6.0 => ACCENT_RED,
            Some(t) if t >= target => ACCENT_ORANGE,
            Some(t) if t >= target - 5.0 => ACCENT_AMBER,
            Some(_) => ACCENT_GREEN,
        }
    }

    fn format_duration(secs: f64) -> String {
        let s = secs.max(0.0) as u64;
        if s >= 3600 {
            format!("{}h {}m", s / 3600, (s % 3600) / 60)
        } else if s >= 60 {
            format!("{}m {}s", s / 60, s % 60)
        } else {
            format!("{s}s")
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        let Some(actions) = self.tray.as_ref().map(|t| t.poll_actions()) else {
            return;
        };
        for action in actions {
            match action {
                TrayAction::Open => {
                    self._hidden_to_tray = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::SelectProfile(id) => self.select_profile(id),
                TrayAction::TogglePause => self.toggle_pause(),
                TrayAction::Exit => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        if self.last_tray_update.elapsed() >= Duration::from_secs(2) {
            self.last_tray_update = Instant::now();
            let hs = self
                .snapshot
                .reading
                .gpu_hotspot_c
                .map(|v| format!("{v:.0}°C"))
                .unwrap_or_else(|| "--".to_string());
            let tip = format!(
                "Victus Thermal • {} • {}W • {}",
                hs,
                self.snapshot.target_power_w,
                self.snapshot.mode.label()
            );
            let c = Self::mode_color(self.snapshot.mode);
            if let Some(tray) = &self.tray {
                tray.update_status(&tip, [c.r(), c.g(), c.b(), 255]);
            }
        }
    }

    fn card_frame() -> Frame {
        Frame::new()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(12))
    }

    fn draw_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
        Frame::new()
            .fill(color.gamma_multiply(0.14))
            .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
            .corner_radius(CornerRadius::same(20))
            .inner_margin(Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.label(RichText::new(text).size(11.0).strong().color(color));
            });
    }

    fn draw_kpi_card(
        ui: &mut egui::Ui,
        label: &str,
        value: &str,
        unit: &str,
        subtitle: &str,
        accent: Color32,
        progress: f32,
    ) {
        Self::card_frame().show(ui, |ui| {
            ui.set_min_width(110.0);
            ui.horizontal(|ui| {
                // Small status dot
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, accent);
                ui.label(RichText::new(label).size(10.5).strong().color(TEXT_MUTED));
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                ui.label(RichText::new(value).size(26.0).strong().color(TEXT_PRIMARY));
                if !unit.is_empty() {
                    ui.add_space(1.0);
                    ui.label(RichText::new(unit).size(13.0).color(TEXT_MUTED));
                }
            });

            ui.add_space(5.0);
            // Compact progress bar
            let bar_height = 4.0;
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), bar_height),
                egui::Sense::hover(),
            );
            ui.painter()
                .rect_filled(rect, CornerRadius::same(2), BG_ELEVATED);
            let frac = progress.clamp(0.0, 1.0);
            if frac > 0.01 {
                let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, bar_height));
                ui.painter()
                    .rect_filled(fill, CornerRadius::same(2), accent);
            }

            ui.add_space(5.0);
            ui.label(RichText::new(subtitle).size(10.5).color(TEXT_DIM));
        });
    }

    fn draw_series_chip(
        ui: &mut egui::Ui,
        active: &mut bool,
        name: &str,
        live: String,
        color: Color32,
    ) {
        let fill = if *active {
            color.gamma_multiply(0.14)
        } else {
            BG_ELEVATED
        };
        let stroke = if *active {
            Stroke::new(1.0, color.gamma_multiply(0.55))
        } else {
            Stroke::new(1.0, BORDER)
        };
        let resp = Frame::new()
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        r.center(),
                        3.5,
                        if *active { color } else { TEXT_DIM },
                    );
                    ui.label(
                        RichText::new(name)
                            .size(11.0)
                            .color(if *active { TEXT_PRIMARY } else { TEXT_DIM }),
                    );
                    ui.label(
                        RichText::new(live)
                            .size(11.0)
                            .strong()
                            .color(if *active { color } else { TEXT_DIM }),
                    );
                });
            })
            .response;
        let click = ui.interact(resp.rect, resp.id.with("chip"), egui::Sense::click());
        if click.clicked() {
            *active = !*active;
        }
        if click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    fn draw_banners(&mut self, ui: &mut egui::Ui) {
        if self.snapshot.is_mock {
            Frame::new()
                .fill(Color32::from_rgb(48, 24, 68))
                .stroke(Stroke::new(1.0, ACCENT_VIOLET))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(
                                "SIMULATOR MODE — Showing fake readings. Not controlling real hardware.",
                            )
                            .size(12.0)
                            .strong()
                            .color(Color32::from_rgb(233, 213, 255)),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Switch to Real Hardware")
                                            .size(11.5)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(124, 58, 237)),
                                )
                                .clicked()
                            {
                                self.cli_mock = false;
                                self.config.mock_mode = false;
                                self.apply_now();
                            }
                        });
                    });
                });
            ui.add_space(6.0);
        } else if !self.is_elevated && !self.config.cppc_only_mode {
            Frame::new()
                .fill(Color32::from_rgb(56, 34, 12))
                .stroke(Stroke::new(1.0, ACCENT_AMBER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "Not running as Administrator — RyzenAdj SMU cannot load. Launch the Release .exe (UAC) for wattage control.",
                        )
                        .size(12.0)
                        .strong()
                        .color(Color32::from_rgb(254, 215, 170)),
                    );
                });
            ui.add_space(6.0);
        }
    }

    fn render_dashboard(&mut self, ui: &mut egui::Ui) {
        let profile = self.config.active_profile_settings();
        self.draw_banners(ui);

        // Compact Live Status Strip
        let mode_col = Self::mode_color(self.snapshot.mode);
        Frame::new()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0, mode_col.gamma_multiply(0.35)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    Self::draw_pill(ui, self.snapshot.mode.label(), mode_col);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&self.snapshot.status_message)
                            .size(12.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (pause_lbl, pause_fill) = if self.paused {
                            ("Resume", ACCENT_GREEN)
                        } else {
                            ("Pause", BG_ELEVATED)
                        };
                        let pause_txt = if self.paused {
                            Color32::from_rgb(10, 14, 20)
                        } else {
                            TEXT_PRIMARY
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(pause_lbl).size(11.5).strong().color(pause_txt),
                                )
                                .fill(pause_fill)
                                .stroke(Stroke::new(1.0, BORDER)),
                            )
                            .on_hover_text("Pause control and temporarily restore default power/boost")
                            .clicked()
                        {
                            self.toggle_pause();
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Re-probe SMU").size(11.5).color(TEXT_MUTED),
                                )
                                .fill(BG_ELEVATED)
                                .stroke(Stroke::new(1.0, BORDER)),
                            )
                            .on_hover_text("Retry connecting to RyzenAdj SMU (useful after closing an anti-cheat game)")
                            .clicked()
                        {
                            self.worker.send(WorkerCommand::ForceSmuProbe);
                            self.set_toast("Probing RyzenAdj SMU...", false);
                        }
                    });
                });
            });

        ui.add_space(10.0);

        // 4 Hero KPI Cards
        let hs = self.snapshot.reading.gpu_hotspot_c;
        let core = self.snapshot.reading.gpu_core_c;
        let cpu = self.snapshot.reading.cpu_tctl_c;
        let draw = self.snapshot.reading.socket_power_w;
        let smu_active = self.snapshot.smu_available && !self.config.cppc_only_mode;

        let (pwr_val, pwr_unit, pwr_sub, pwr_col, pwr_prog) = if smu_active {
            let frac = (self.snapshot.target_power_w as f32 / profile.max_power_w.max(1) as f32)
                .clamp(0.0, 1.0);
            let sub = draw
                .map(|w| {
                    format!(
                        "F {}W / S {}W • Draw {w:.1}W",
                        self.snapshot.target_fast_w, self.snapshot.target_slow_w
                    )
                })
                .unwrap_or_else(|| {
                    format!(
                        "Fast {}W • Slow {}W",
                        self.snapshot.target_fast_w, self.snapshot.target_slow_w
                    )
                });
            let col = if self.snapshot.target_power_w <= profile.min_power_w + 5 {
                ACCENT_AMBER
            } else {
                ACCENT_VIOLET
            };
            (format!("{}", self.snapshot.target_power_w), "W", sub, col, frac)
        } else {
            (
                "CPPC".to_string(),
                "",
                format!(
                    "SMU unavailable • Boost {}",
                    if self.snapshot.boost_enabled { "ON" } else { "OFF" }
                ),
                ACCENT_AMBER,
                if self.snapshot.boost_enabled { 1.0 } else { 0.35 },
            )
        };

        let core_sub = if self.snapshot.adlx_available {
            match (hs, core) {
                (Some(h), Some(c)) => format!("ADLX Live • Δ {:.0}°C", (h - c).max(0.0)),
                _ => "ADLX Live".to_string(),
            }
        } else {
            "ADLX Offline".to_string()
        };

        ui.columns(4, |cols| {
            Self::draw_kpi_card(
                &mut cols[0],
                "GPU HOTSPOT",
                &hs.map(|v| format!("{v:.1}")).unwrap_or_else(|| "--".into()),
                "°C",
                &format!("Target {:.0}°C • Peak {:.0}°C", profile.target_hotspot_c, self.snapshot.peak_hotspot_c),
                Self::temp_color(hs, profile.target_hotspot_c),
                hs.map(|v| v as f32 / 105.0).unwrap_or(0.0),
            );
            Self::draw_kpi_card(
                &mut cols[1],
                "GPU CORE",
                &core.map(|v| format!("{v:.1}")).unwrap_or_else(|| "--".into()),
                "°C",
                &core_sub,
                ACCENT_CYAN,
                core.map(|v| v as f32 / 100.0).unwrap_or(0.0),
            );
            Self::draw_kpi_card(
                &mut cols[2],
                "CPU TCTL",
                &cpu.map(|v| format!("{v:.1}")).unwrap_or_else(|| "--".into()),
                "°C",
                &format!(
                    "Target {:.0}°C • Boost {}",
                    profile.target_cpu_tctl_c,
                    if self.snapshot.boost_enabled { "ON" } else { "OFF" }
                ),
                Self::temp_color(cpu, profile.target_cpu_tctl_c),
                cpu.map(|v| v as f32 / 105.0).unwrap_or(0.0),
            );
            Self::draw_kpi_card(
                &mut cols[3],
                "POWER LIMIT",
                &pwr_val,
                pwr_unit,
                &pwr_sub,
                pwr_col,
                pwr_prog,
            );
        });

        ui.add_space(10.0);

        // Live Telemetry Chart Card with interactive series toggle chips
        Self::card_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("LIVE TELEMETRY").size(10.5).strong().color(TEXT_MUTED));
                ui.add_space(6.0);
                Self::draw_series_chip(
                    ui,
                    &mut self.plot_toggles.hotspot,
                    "Hotspot",
                    hs.map(|v| format!("{v:.0}°")).unwrap_or_else(|| "--".into()),
                    ACCENT_ORANGE,
                );
                Self::draw_series_chip(
                    ui,
                    &mut self.plot_toggles.core,
                    "Core",
                    core.map(|v| format!("{v:.0}°")).unwrap_or_else(|| "--".into()),
                    ACCENT_CYAN,
                );
                Self::draw_series_chip(
                    ui,
                    &mut self.plot_toggles.cpu_tctl,
                    "CPU",
                    cpu.map(|v| format!("{v:.0}°")).unwrap_or_else(|| "--".into()),
                    ACCENT_ROSE,
                );
                Self::draw_series_chip(
                    ui,
                    &mut self.plot_toggles.power_limit,
                    "Limit",
                    format!("{}W", self.snapshot.target_power_w),
                    ACCENT_VIOLET,
                );
                Self::draw_series_chip(
                    ui,
                    &mut self.plot_toggles.socket_draw,
                    "Draw",
                    draw.map(|v| format!("{v:.0}W")).unwrap_or_else(|| "--".into()),
                    ACCENT_EMERALD,
                );
            });

            ui.add_space(8.0);

            let hotspot_pts: PlotPoints = self
                .snapshot
                .history
                .iter()
                .filter_map(|p| p.gpu_hotspot_c.map(|v| [p.t_sec, v]))
                .collect();
            let core_pts: PlotPoints = self
                .snapshot
                .history
                .iter()
                .filter_map(|p| p.gpu_core_c.map(|v| [p.t_sec, v]))
                .collect();
            let cpu_pts: PlotPoints = self
                .snapshot
                .history
                .iter()
                .filter_map(|p| p.cpu_tctl_c.map(|v| [p.t_sec, v]))
                .collect();
            let power_pts: PlotPoints = self
                .snapshot
                .history
                .iter()
                .map(|p| [p.t_sec, p.target_power_w])
                .collect();
            let draw_pts: PlotPoints = self
                .snapshot
                .history
                .iter()
                .filter_map(|p| p.socket_power_w.map(|v| [p.t_sec, v]))
                .collect();

            let toggles = self.plot_toggles;
            Plot::new("thermal_plot")
                .height(235.0)
                .x_axis_label("Time (s)")
                .y_axis_label("°C  /  W")
                .default_y_bounds(0.0, 105.0)
                .include_y(0.0)
                .include_y(105.0)
                .auto_bounds([true, true])
                .allow_drag(false)
                .allow_zoom(false)
                .allow_scroll(false)
                .allow_boxed_zoom(false)
                .show_grid([true, true])
                .show(ui, |plot_ui| {
                    plot_ui.set_plot_bounds_y(0.0..=105.0);
                    plot_ui.hline(
                        HLine::new("Target", profile.target_hotspot_c)
                            .color(ACCENT_RED.gamma_multiply(0.55))
                            .width(1.2),
                    );
                    if toggles.hotspot {
                        plot_ui.line(
                            Line::new("GPU Hotspot (°C)", hotspot_pts)
                                .color(ACCENT_ORANGE)
                                .width(2.2),
                        );
                    }
                    if toggles.core {
                        plot_ui.line(
                            Line::new("GPU Core (°C)", core_pts)
                                .color(ACCENT_CYAN)
                                .width(1.7),
                        );
                    }
                    if toggles.cpu_tctl {
                        plot_ui.line(
                            Line::new("CPU Tctl (°C)", cpu_pts)
                                .color(ACCENT_ROSE)
                                .width(1.7),
                        );
                    }
                    if toggles.power_limit {
                        plot_ui.line(
                            Line::new("Power Limit (W)", power_pts)
                                .color(ACCENT_VIOLET)
                                .width(1.7),
                        );
                    }
                    if toggles.socket_draw {
                        plot_ui.line(
                            Line::new("Socket Draw (W)", draw_pts)
                                .color(ACCENT_EMERALD)
                                .width(1.5),
                        );
                    }
                });
        });

        ui.add_space(10.0);

        // Unified Profile & Target Control Card
        let mut changed = false;
        let mut apply_clicked = false;
        let mut clicked_profile: Option<ProfileId> = None;

        let active_prof = self.config.active_profile;
        let (btn_text, btn_fill) = if self.paused || !self.applied_once {
            ("Apply & Start", ACCENT_GREEN)
        } else if self.pending_apply {
            ("Apply Changes", ACCENT_ORANGE)
        } else {
            ("Applied", ACCENT_BLUE)
        };
        let btn_text_col = if self.paused || !self.applied_once {
            Color32::from_rgb(10, 18, 12)
        } else {
            Color32::WHITE
        };

        let cp = &mut self.config.custom_profile;
        Self::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("PROFILE").size(10.5).strong().color(TEXT_MUTED));
                ui.add_space(6.0);
                for id in ProfileId::ALL {
                    let selected = active_prof == id;
                    let sub = match id {
                        ProfileId::Silent => "Silent  78°C",
                        ProfileId::Balanced => "Balanced  85°C",
                        ProfileId::Gaming => "Gaming  90°C",
                        ProfileId::Custom => "Custom",
                    };
                    let fill = if selected {
                        ACCENT_CYAN.gamma_multiply(0.18)
                    } else {
                        BG_ELEVATED
                    };
                    let stroke = if selected {
                        Stroke::new(1.2, ACCENT_CYAN)
                    } else {
                        Stroke::new(1.0, BORDER)
                    };
                    let txt_col = if selected { TEXT_PRIMARY } else { TEXT_MUTED };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(sub).size(11.5).strong().color(txt_col))
                                .fill(fill)
                                .stroke(stroke)
                                .min_size(Vec2::new(88.0, 26.0)),
                        )
                        .clicked()
                    {
                        clicked_profile = Some(id);
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let btn = egui::Button::new(
                        RichText::new(btn_text).size(12.0).strong().color(btn_text_col),
                    )
                    .fill(btn_fill)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(118.0, 28.0));
                    if ui
                        .add(btn)
                        .on_hover_text("Save settings, start/unpause the thermostat, and apply immediately")
                        .clicked()
                    {
                        apply_clicked = true;
                    }
                });
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = 135.0;
                ui.label(RichText::new("Target").size(12.0).color(TEXT_MUTED));
                if ui
                    .add(egui::Slider::new(&mut cp.target_hotspot_c, 65.0..=98.0).suffix(" °C"))
                    .changed()
                {
                    changed = true;
                }
                ui.add_space(12.0);
                ui.label(RichText::new("Min").size(12.0).color(TEXT_MUTED));
                if ui
                    .add(egui::Slider::new(&mut cp.min_power_w, 15..=60).suffix(" W"))
                    .changed()
                {
                    if cp.max_power_w < cp.min_power_w {
                        cp.max_power_w = cp.min_power_w;
                    }
                    changed = true;
                }
                ui.add_space(12.0);
                ui.label(RichText::new("Max").size(12.0).color(TEXT_MUTED));
                if ui
                    .add(egui::Slider::new(&mut cp.max_power_w, 25..=100).suffix(" W"))
                    .changed()
                {
                    if cp.min_power_w > cp.max_power_w {
                        cp.min_power_w = cp.max_power_w;
                    }
                    changed = true;
                }
                if self.pending_apply {
                    ui.add_space(8.0);
                    Self::draw_pill(ui, "Unapplied", ACCENT_ORANGE);
                }
            });
        });

        if let Some(id) = clicked_profile {
            self.select_profile(id);
        }
        if changed {
            self.config.active_profile = ProfileId::Custom;
            self.pending_apply = true;
        }
        if apply_clicked {
            self.apply_now();
        }
    }

    fn settings_row(ui: &mut egui::Ui, label: &str, hint: &str, add_widget: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_min_width(280.0);
                ui.label(RichText::new(label).size(12.5).color(TEXT_PRIMARY));
                if !hint.is_empty() {
                    ui.label(RichText::new(hint).size(10.5).color(TEXT_DIM));
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed = add_widget(ui);
            });
        });
        changed
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        let mut dirty = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            // Card 1: Thermostat & Algorithm
            Self::card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("THERMOSTAT & ALGORITHM (CUSTOM PROFILE)")
                        .size(11.0)
                        .strong()
                        .color(ACCENT_CYAN),
                );
                ui.add_space(8.0);
                let cp = &mut self.config.custom_profile;

                dirty |= Self::settings_row(
                    ui,
                    "Control Algorithm",
                    "Hysteresis is predictable; PID reacts smoothly to slopes",
                    |ui| {
                        let mut c = false;
                        if ui
                            .selectable_label(cp.algorithm == ControlAlgorithm::Pid, "PID")
                            .clicked()
                        {
                            cp.algorithm = ControlAlgorithm::Pid;
                            c = true;
                        }
                        if ui
                            .selectable_label(
                                cp.algorithm == ControlAlgorithm::Hysteresis,
                                "Hysteresis",
                            )
                            .clicked()
                        {
                            cp.algorithm = ControlAlgorithm::Hysteresis;
                            c = true;
                        }
                        c
                    },
                );
                ui.add_space(4.0);
                dirty |= Self::settings_row(ui, "Target CPU Tctl", "Also triggers throttling if CPU hits this limit", |ui| {
                    ui.add(egui::Slider::new(&mut cp.target_cpu_tctl_c, 65.0..=100.0).suffix(" °C")).changed()
                });
                dirty |= Self::settings_row(ui, "Hysteresis Deadband", "Cooling margin below target before ramping back up", |ui| {
                    ui.add(egui::Slider::new(&mut cp.hysteresis_c, 0.5..=8.0).suffix(" °C")).changed()
                });
                dirty |= Self::settings_row(ui, "Step Down / Step Up", "Wattage decrease when hot vs increase when cool", |ui| {
                    let a = ui.add(egui::Slider::new(&mut cp.step_up_w, 1..=5).prefix("+").suffix("W")).changed();
                    let b = ui.add(egui::Slider::new(&mut cp.step_down_w, 1..=10).prefix("-").suffix("W")).changed();
                    a || b
                });
                dirty |= Self::settings_row(ui, "Emergency Margin", "Degrees over target to drop immediately to min W", |ui| {
                    ui.add(egui::Slider::new(&mut cp.critical_margin_c, 3.0..=18.0).prefix("+").suffix(" °C")).changed()
                });
                dirty |= Self::settings_row(ui, "Allow CPU Boost", "Toggle Windows CPPC turbo boost when temps are cool", |ui| {
                    ui.checkbox(&mut cp.allow_cpu_boost, "").changed()
                });

                if cp.algorithm == ControlAlgorithm::Pid {
                    ui.separator();
                    dirty |= Self::settings_row(ui, "PID Gains (Kp / Ki / Kd)", "Tune responsiveness if using PID mode", |ui| {
                        let d = ui.add(egui::DragValue::new(&mut cp.pid_kd).speed(0.05).range(0.0..=5.0).prefix("Kd ")).changed();
                        let i = ui.add(egui::DragValue::new(&mut cp.pid_ki).speed(0.02).range(0.0..=2.0).prefix("Ki ")).changed();
                        let p = ui.add(egui::DragValue::new(&mut cp.pid_kp).speed(0.05).range(0.0..=10.0).prefix("Kp ")).changed();
                        p || i || d
                    });
                }
            });

            ui.add_space(10.0);

            // Card 2: Hardware & Safety
            Self::card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("HARDWARE & SAFETY")
                        .size(11.0)
                        .strong()
                        .color(ACCENT_VIOLET),
                );
                ui.add_space(8.0);
                dirty |= Self::settings_row(ui, "Poll Interval", "How often sensors are sampled (1000 ms recommended)", |ui| {
                    ui.add(egui::Slider::new(&mut self.config.poll_interval_ms, 250..=5000).suffix(" ms")).changed()
                });
                dirty |= Self::settings_row(ui, "SmartShift Re-apply Interval", "Re-enforces wattage limits to resist OEM resets", |ui| {
                    ui.add(egui::Slider::new(&mut self.config.reapply_interval_s, 1..=15).suffix(" s")).changed()
                });
                dirty |= Self::settings_row(ui, "EMA Smoothing Alpha", "Lower = smoother graphs, higher = faster reaction", |ui| {
                    ui.add(egui::Slider::new(&mut self.config.ema_alpha, 0.1..=1.0)).changed()
                });
                dirty |= Self::settings_row(ui, "Default Restore Power", "Applied automatically when exiting or pausing", |ui| {
                    ui.add(egui::Slider::new(&mut self.config.default_restore_power_w, 35..=100).suffix(" W")).changed()
                });
                dirty |= Self::settings_row(ui, "Boost Anti-Flap Dwell", "Minimum seconds between CPU boost ON/OFF toggles", |ui| {
                    ui.add(egui::Slider::new(&mut self.config.boost_dwell_seconds, 0..=45).suffix(" s")).changed()
                });
                dirty |= Self::settings_row(ui, "Boost Cutoff Power", "In SMU mode, only disable boost at or below this W", |ui| {
                    ui.add(egui::Slider::new(&mut self.config.boost_off_power_threshold_w, 15..=80).suffix(" W")).changed()
                });
                dirty |= Self::settings_row(ui, "Fast / Slow Burst Offsets", "Headroom added above STAPM for snappier bursts", |ui| {
                    let f = ui.add(egui::Slider::new(&mut self.config.fast_boost_offset_w, 0..=20).prefix("Fast +").suffix("W")).changed();
                    let s = ui.add(egui::Slider::new(&mut self.config.slow_boost_offset_w, 0..=15).prefix("Slow +").suffix("W")).changed();
                    if self.config.slow_boost_offset_w > self.config.fast_boost_offset_w {
                        self.config.slow_boost_offset_w = self.config.fast_boost_offset_w;
                    }
                    f || s
                });
                dirty |= Self::settings_row(ui, "Drive from CPU Tctl", "Take whichever is hotter relative to target", |ui| {
                    ui.checkbox(&mut self.config.drive_with_cpu_tctl, "").changed()
                });
                dirty |= Self::settings_row(ui, "Force CPPC-Only Mode", "EAC-safe: skip WinRing0 SMU writes entirely", |ui| {
                    ui.checkbox(&mut self.config.cppc_only_mode, "").changed()
                });
                dirty |= Self::settings_row(ui, "Auto-Gaming on Charger (AC)", "Switch to Gaming & activate when plugged in", |ui| {
                    ui.checkbox(&mut self.config.ac_auto_gaming, "").changed()
                });
                dirty |= Self::settings_row(ui, "Auto-Silent on Battery", "Switches to Silent profile automatically when unplugged", |ui| {
                    ui.checkbox(&mut self.config.battery_auto_silent, "").changed()
                });
                dirty |= Self::settings_row(ui, "Simulator / Mock Mode", "Safe fake hardware readings for UI testing", |ui| {
                    ui.checkbox(&mut self.config.mock_mode, "").changed()
                });
            });

            ui.add_space(10.0);

            // Card 3: App & Startup
            Self::card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("APP & STARTUP")
                        .size(11.0)
                        .strong()
                        .color(ACCENT_GREEN),
                );
                ui.add_space(8.0);
                dirty |= Self::settings_row(ui, "Minimize to Tray on Close", "Clicking X keeps the controller active in the tray", |ui| {
                    ui.checkbox(&mut self.config.minimize_to_tray_on_close, "").changed()
                });
                dirty |= Self::settings_row(ui, "Start Minimized to Tray", "Launch silently in the background", |ui| {
                    ui.checkbox(&mut self.config.start_minimized, "").changed()
                });
                dirty |= Self::settings_row(ui, "Activate Thermostat on Launch", "Start regulating immediately without clicking Apply", |ui| {
                    ui.checkbox(&mut self.config.start_active, "").changed()
                });

                let mut startup = self.config.run_at_startup;
                let mut startup_err: Option<String> = None;
                let mut startup_ok: Option<bool> = None;
                Self::settings_row(
                    ui,
                    "Run at Windows Logon",
                    "Uses Scheduled Task with Highest Privileges (no UAC prompt)",
                    |ui| {
                        if ui.checkbox(&mut startup, "").changed() {
                            match set_run_at_startup(startup) {
                                Ok(()) => startup_ok = Some(startup),
                                Err(e) => startup_err = Some(e),
                            }
                        }
                        false
                    },
                );
                if let Some(enabled) = startup_ok {
                    self.config.run_at_startup = enabled;
                    dirty = true;
                    self.set_toast(
                        if enabled {
                            "Startup task registered"
                        } else {
                            "Startup task removed"
                        },
                        false,
                    );
                } else if let Some(err) = startup_err {
                    self.set_toast(format!("Startup error: {err}"), true);
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Save & Apply Settings")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(ACCENT_BLUE)
                        .min_size(Vec2::new(150.0, 28.0)),
                    )
                    .clicked()
                    || dirty
                {
                    self.save_and_push_config();
                    if !dirty {
                        self.set_toast("Settings saved to config.toml", false);
                    }
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Restore Defaults Now").color(TEXT_PRIMARY))
                            .fill(BG_ELEVATED)
                            .stroke(Stroke::new(1.0, BORDER)),
                    )
                    .clicked()
                {
                    self.worker.send(WorkerCommand::RestoreDefaultsNow);
                    self.set_toast("Restored default power & boost", false);
                }
            });
        });
    }

    fn draw_health_card(ui: &mut egui::Ui, title: &str, ok: bool, detail: &str) {
        let color = if ok { ACCENT_GREEN } else { ACCENT_AMBER };
        Self::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(12.0).strong().color(TEXT_PRIMARY));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Self::draw_pill(ui, if ok { "OK" } else { "Fallback" }, color);
                });
            });
            ui.add_space(4.0);
            ui.label(RichText::new(detail).size(11.0).color(TEXT_MUTED));
        });
    }

    fn render_diagnostics(&self, ui: &mut egui::Ui) {
        // 3 Backend Health Cards
        ui.columns(3, |cols| {
            Self::draw_health_card(
                &mut cols[0],
                "ADLX GPU Sensors",
                self.snapshot.adlx_available,
                &self.snapshot.adlx_detail,
            );
            Self::draw_health_card(
                &mut cols[1],
                "RyzenAdj SMU",
                self.snapshot.smu_available,
                &self.snapshot.smu_detail,
            );
            Self::draw_health_card(
                &mut cols[2],
                "Elevation & Power",
                self.is_elevated || self.snapshot.is_mock,
                if self.snapshot.is_mock {
                    "Mock simulator active"
                } else if self.is_elevated {
                    "Running as Administrator"
                } else {
                    "Standard user (no WinRing0)"
                },
            );
        });

        ui.add_space(10.0);

        Self::card_frame().show(ui, |ui| {
            ui.label(
                RichText::new("SESSION METRICS")
                    .size(11.0)
                    .strong()
                    .color(ACCENT_CYAN),
            );
            ui.add_space(8.0);
            egui::Grid::new("diag_grid")
                .num_columns(2)
                .spacing([36.0, 8.0])
                .striped(true)
                .show(ui, |ui| {
                    let row = |ui: &mut egui::Ui, k: &str, v: String| {
                        ui.label(RichText::new(k).size(12.0).color(TEXT_MUTED));
                        ui.label(RichText::new(v).size(12.0).strong().color(TEXT_PRIMARY));
                        ui.end_row();
                    };

                    row(ui, "Uptime", Self::format_duration(self.snapshot.elapsed_sec));
                    row(ui, "Power Source", self.snapshot.reading.power_source.label().to_string());
                    row(ui, "Peak GPU Hotspot", format!("{:.1} °C", self.snapshot.peak_hotspot_c));
                    row(ui, "Peak CPU Tctl", format!("{:.1} °C", self.snapshot.peak_cpu_tctl_c));
                    row(
                        ui,
                        "Smoothed Hotspot / CPU",
                        format!(
                            "{} / {}",
                            self.snapshot
                                .smoothed_hotspot_c
                                .map(|v| format!("{v:.1} °C"))
                                .unwrap_or_else(|| "--".into()),
                            self.snapshot
                                .smoothed_cpu_tctl_c
                                .map(|v| format!("{v:.1} °C"))
                                .unwrap_or_else(|| "--".into()),
                        ),
                    );
                    row(
                        ui,
                        "STAPM Value / Limit",
                        format!(
                            "{} / {}",
                            self.snapshot
                                .reading
                                .stapm_value_w
                                .map(|v| format!("{v:.1} W"))
                                .unwrap_or_else(|| "--".into()),
                            self.snapshot
                                .reading
                                .stapm_limit_w
                                .map(|v| format!("{v:.1} W"))
                                .unwrap_or_else(|| "--".into()),
                        ),
                    );
                    row(
                        ui,
                        "APU / dGPU Skin Temp",
                        format!(
                            "{} / {}",
                            self.snapshot
                                .reading
                                .apu_skin_temp_c
                                .map(|v| format!("{v:.1} °C"))
                                .unwrap_or_else(|| "--".into()),
                            self.snapshot
                                .reading
                                .dgpu_skin_temp_c
                                .map(|v| format!("{v:.1} °C"))
                                .unwrap_or_else(|| "--".into()),
                        ),
                    );
                    row(ui, "WinRing0x64.sys Driver", if self.snapshot.winring0_present { "Present".to_string() } else { "MISSING (check Windows Security / Defender)".to_string() });
                    row(ui, "STAPM / Slow / Fast Targets", format!("{}W / {}W / {}W", self.snapshot.target_power_w, self.snapshot.target_slow_w, self.snapshot.target_fast_w));
                    row(ui, "Sleep / Resume Recoveries", self.snapshot.wake_count.to_string());
                    row(ui, "SmartShift Resets Countered", self.snapshot.smu_reset_count.to_string());
                    row(ui, "Time Throttled", Self::format_duration(self.snapshot.throttle_seconds));
                    row(ui, "Time in CPPC Fallback", Self::format_duration(self.snapshot.fallback_seconds));
                    row(ui, "Config Path", self.config_path.display().to_string());
                });
        });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Open Logs Folder").color(TEXT_PRIMARY))
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER)),
                )
                .clicked()
            {
                if let Some(dir) = self.config_path.parent() {
                    let logs = dir.join("logs");
                    let _ = Command::new("explorer").arg(logs).spawn();
                }
            }
            if ui
                .add(
                    egui::Button::new(RichText::new("Open Config Folder").color(TEXT_PRIMARY))
                        .fill(BG_ELEVATED)
                        .stroke(Stroke::new(1.0, BORDER)),
                )
                .clicked()
            {
                if let Some(dir) = self.config_path.parent() {
                    let _ = Command::new("explorer").arg(dir).spawn();
                }
            }
        });

        if let Some(err) = &self.snapshot.last_error {
            ui.add_space(10.0);
            Frame::new()
                .fill(Color32::from_rgb(56, 20, 26))
                .stroke(Stroke::new(1.0, ACCENT_RED.gamma_multiply(0.6)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Last Backend Error: {err}"))
                            .size(11.5)
                            .color(Color32::from_rgb(254, 202, 202)),
                    );
                });
        }
    }
}

impl eframe::App for ThermalApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Drain freshest snapshot from worker.
        while let Ok(snap) = self.worker.snap_rx.try_recv() {
            if let Some((profile_id, msg)) = snap.auto_profile_event.clone() {
                if profile_id == ProfileId::Gaming {
                    self.config.active_profile = ProfileId::Gaming;
                    self.paused = false;
                    self.applied_once = true;
                    let _ = self.config.save_to(&self.config_path);
                }
                self.set_toast(msg, false);
            }
            self.snapshot = snap;
        }

        // Handle tray icon events.
        self.handle_tray(&ctx);

        // Minimize to tray on X when enabled.
        if ctx.input(|i| i.viewport().close_requested())
            && self.config.minimize_to_tray_on_close
            && !self.allow_close
            && self.tray.is_some()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            self._hidden_to_tray = true;
        }

        ctx.request_repaint_after(Duration::from_millis(500));

        // Header bar
        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let dot_col = Self::mode_color(self.snapshot.mode);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.5, dot_col);
                ui.label(
                    RichText::new("Victus Thermal")
                        .size(15.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(12.0);

                for (tab, title) in [
                    (Tab::Dashboard, "Dashboard"),
                    (Tab::Settings, "Settings"),
                    (Tab::Diagnostics, "Diagnostics"),
                ] {
                    let selected = self.active_tab == tab;
                    let fill = if selected { BG_ELEVATED } else { Color32::TRANSPARENT };
                    let stroke = if selected {
                        Stroke::new(1.0, BORDER)
                    } else {
                        Stroke::NONE
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(title)
                                    .size(12.5)
                                    .strong()
                                    .color(if selected { TEXT_PRIMARY } else { TEXT_MUTED }),
                            )
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(7)),
                        )
                        .clicked()
                    {
                        self.active_tab = tab;
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let pwr_col = match self.snapshot.reading.power_source {
                        PowerSource::Ac => ACCENT_GREEN,
                        PowerSource::Battery => ACCENT_AMBER,
                        PowerSource::Unknown => TEXT_MUTED,
                    };
                    Self::draw_pill(ui, self.snapshot.reading.power_source.label(), pwr_col);
                });
            });
            ui.add_space(4.0);
        });

        // Fixed footer bar (prevents layout jumping when toasts appear)
        egui::Panel::bottom("footer").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Peak GPU {:.1}°C  •  Peak CPU {:.1}°C  •  Uptime {}",
                        self.snapshot.peak_hotspot_c,
                        self.snapshot.peak_cpu_tctl_c,
                        Self::format_duration(self.snapshot.elapsed_sec),
                    ))
                    .size(11.0)
                    .color(TEXT_DIM),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some((msg, at, is_err)) = &self.toast {
                        if at.elapsed() < Duration::from_secs(4) {
                            let col = if *is_err { ACCENT_RED } else { ACCENT_GREEN };
                            ui.label(RichText::new(msg).size(11.0).strong().color(col));
                        }
                    } else {
                        ui.label(
                            RichText::new("X minimizes to tray • Right-click tray to exit")
                                .size(10.5)
                                .color(TEXT_DIM),
                        );
                    }
                });
            });
            ui.add_space(2.0);
        });

        // Main content area
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG_BASE).inner_margin(Margin::same(14)))
            .show(ui, |ui| match self.active_tab {
                Tab::Dashboard => self.render_dashboard(ui),
                Tab::Settings => self.render_settings(ui),
                Tab::Diagnostics => self.render_diagnostics(ui),
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.worker.shutdown();
    }
}

fn apply_obsidian_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);

    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT_PRIMARY);
    v.panel_fill = Color32::from_rgb(14, 18, 26);
    v.window_fill = BG_BASE;
    v.extreme_bg_color = Color32::from_rgb(12, 16, 23);
    v.faint_bg_color = Color32::from_rgb(22, 28, 40);

    v.widgets.noninteractive.bg_fill = BG_CARD;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(7);

    v.widgets.inactive.bg_fill = BG_ELEVATED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.corner_radius = CornerRadius::same(7);

    v.widgets.hovered.bg_fill = Color32::from_rgb(35, 44, 62);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_CYAN.gamma_multiply(0.6));
    v.widgets.hovered.corner_radius = CornerRadius::same(7);

    v.widgets.active.bg_fill = ACCENT_CYAN.gamma_multiply(0.25);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_CYAN);
    v.widgets.active.corner_radius = CornerRadius::same(7);

    v.selection.bg_fill = ACCENT_CYAN.gamma_multiply(0.25);
    v.selection.stroke = Stroke::new(1.0, ACCENT_CYAN);
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(10);
    v.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };

    style.visuals = v;
    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.set_theme(egui::Theme::Dark);
}
