#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! Task Manager Plus desktop UI (egui/eframe).
//!
//! Six group pills across the top, a leaf tab row for the selected group, a Colors side
//! panel, and live refreshing views. Every leaf tab renders real collected data and marks
//! metrics without a collector as unknown instead of fabricating values.

mod state;
mod views;

use chrono::Utc;
use eframe::egui;
use egui::{Color32, RichText, Stroke};
use state::*;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;
use tmp_core::color::{wcag_relative_luminance, Rgba};
use tmp_core::event_kb::EventKnowledgeBase;
use tmp_core::formatting::{format_byte_rate, format_bytes_measured, format_span};
use tmp_core::health_history::{compute_aggregate, parse_jsonl};
use tmp_core::known_drivers::KnownProblemDrivers;
use tmp_core::paths::AppPaths;
use tmp_core::rules::{
    HealthIssue, HistorySnapshot, RuleEvaluationResult, RuleSeverity, RuleValidationResult,
    RulesEngine,
};
use tmp_core::theme::{Palette, THEME_MODES};
use tmp_sys::bag::build_metric_bag;
use tmp_sys::drivers::{self, DeviceRow, DriverServiceRow, FlaggedDriver};
use tmp_sys::events::{self, EventSnapshot};
use tmp_sys::gpu::{self, GpuAdapter};
use tmp_sys::power::{self, PowerStatus};
use tmp_sys::processes::ProcessSort;
use tmp_sys::sampler::{LiveMetrics, Sampler};
use tmp_sys::security::{self, SecuritySnapshot};
use tmp_sys::startup::{self, StartupItem};
use tmp_sys::system::{self, SystemSpecs};

const EVENT_LOOKBACK_HOURS: u32 = 168;
const EVENT_MAX_PER_CHANNEL: usize = 150;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| exe_dir.join("AppData"));
    let mut init_args = vec!["taskmanager-plus-gui".to_string()];
    if args.iter().any(|a| a.eq_ignore_ascii_case("--portable")) {
        init_args.push("--portable".to_string());
    }
    let data_dir = args
        .iter()
        .position(|a| a.eq_ignore_ascii_case("--data-dir"))
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let paths = AppPaths::with_settings_override(&init_args, exe_dir, appdata, data_dir);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1320.0, 860.0])
            .with_min_inner_size([1024.0, 640.0])
            .with_title("Task Manager Plus"),
        ..Default::default()
    };
    eframe::run_native(
        "Task Manager Plus",
        options,
        Box::new(move |cc| Ok(Box::new(GuiApp::new(cc, paths)))),
    )
}

fn c(rgba: Rgba) -> Color32 {
    Color32::from_rgb(rgba.r, rgba.g, rgba.b)
}

fn accent_for(p: &Palette) -> Rgba {
    if wcag_relative_luminance(p.bg) > 0.179 {
        Rgba::rgb(0x00, 0x6C, 0xA8)
    } else {
        Rgba::rgb(0x3F, 0xA7, 0xFF)
    }
}

fn install_system_fonts(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "C:\\Windows\\Fonts\\tahoma.ttf",
    ];
    let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("system".to_owned(), egui::FontData::from_owned(bytes));
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, "system".to_owned());
    }
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        family.push("system".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn visuals_from_palette(p: &Palette) -> egui::Visuals {
    let mut v = if wcag_relative_luminance(p.bg) > 0.179 {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    let accent = accent_for(p);
    v.panel_fill = c(p.bg);
    v.window_fill = c(p.bg_panel);
    v.extreme_bg_color = c(p.bg_elevated);
    v.faint_bg_color = c(p.bg_panel);
    v.override_text_color = Some(c(p.text_primary));
    v.widgets.noninteractive.bg_fill = c(p.bg_panel);
    v.widgets.noninteractive.weak_bg_fill = c(p.bg_panel);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, c(p.border));
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, c(p.text_secondary));
    v.widgets.inactive.bg_fill = c(p.bg_elevated);
    v.widgets.inactive.weak_bg_fill = c(p.bg_elevated);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, c(p.text_primary));
    v.widgets.hovered.bg_fill = c(p.bg_hover);
    v.widgets.hovered.weak_bg_fill = c(p.bg_hover);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, c(p.text_primary));
    v.widgets.active.bg_fill = c(p.border);
    v.widgets.active.weak_bg_fill = c(p.border);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, c(p.text_primary));
    v.selection.bg_fill = c(p.border);
    v.selection.stroke = Stroke::new(1.0_f32, c(p.text_primary));
    v.hyperlink_color = c(accent);
    v
}

fn apply_theme(ctx: &egui::Context, config: &ThemeConfig) {
    ctx.set_visuals(visuals_from_palette(&config.resolve()));
}

fn spawn_sampler(tx: mpsc::Sender<LiveMetrics>) {
    std::thread::spawn(move || {
        let mut sampler = Sampler::new();
        loop {
            let metrics = sampler.sample();
            if tx.send(metrics).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(750));
        }
    });
}

struct GuiApp {
    settings_dir: PathBuf,
    theme_path: PathBuf,
    engine: RulesEngine,
    validation: Vec<RuleValidationResult>,
    rx: Receiver<LiveMetrics>,
    latest: Option<LiveMetrics>,
    health: RuleEvaluationResult,
    history: History,
    specs: SystemSpecs,
    startup_items: Vec<StartupItem>,
    nav: NavState,
    theme: ThemeConfig,
    show_colors: bool,
    process_filter: String,
    process_sort: ProcessSort,
    service_filter: ServiceStateFilter,
    services_failed_only: bool,
    last_update: Option<chrono::DateTime<Utc>>,
    sample_count: u64,
    known_drivers_path: PathBuf,
    gpu_adapters: Vec<GpuAdapter>,
    devices: Vec<DeviceRow>,
    driver_services: Vec<DriverServiceRow>,
    flagged_drivers: Vec<FlaggedDriver>,
    power: PowerStatus,
    security: SecuritySnapshot,
    events: EventSnapshot,
    event_kb: EventKnowledgeBase,
    event_filter: String,
    event_level: EventLevelFilter,
}

impl GuiApp {
    fn new(cc: &eframe::CreationContext<'_>, paths: AppPaths) -> Self {
        install_system_fonts(&cc.egui_ctx);
        let settings_dir = paths.settings_directory();
        let theme_path = settings_dir.join("theme-gui.json");
        let theme = ThemeConfig::load(&theme_path);
        apply_theme(&cc.egui_ctx, &theme);

        let rules_dir = settings_dir.join("Rules");
        let _ = RulesEngine::seed_built_in_pack(&rules_dir);
        let mut engine = RulesEngine::new(rules_dir, settings_dir.clone());
        engine.load_packs();
        let validation = engine.validation_results().to_vec();
        let history_path = settings_dir.join("health-history.jsonl");
        if let Ok(text) = std::fs::read_to_string(&history_path) {
            let rows = Arc::new(parse_jsonl(&text));
            if !rows.is_empty() {
                let rows_for_provider = rows.clone();
                engine.set_aggregate_provider(Some(Arc::new(
                    move |metric, agg, over, threshold| {
                        compute_aggregate(&rows_for_provider, metric, agg, over, threshold, Utc::now())
                    },
                )));
            }
        }

        let (tx, rx) = mpsc::channel();
        spawn_sampler(tx);

        let known_drivers_path = settings_dir.join("known-problem-drivers.json");
        let _ = tmp_core::known_drivers::seed_if_missing(&known_drivers_path);
        let known_drivers = KnownProblemDrivers::load(Some(&known_drivers_path));
        let event_kb = EventKnowledgeBase::load(Some(&settings_dir.join("event-kb-overrides.json")));

        Self {
            known_drivers_path,
            gpu_adapters: gpu::list_gpu_adapters(),
            devices: drivers::list_devices(),
            driver_services: drivers::list_driver_services(),
            flagged_drivers: drivers::scan_known_problem_drivers(&known_drivers),
            power: power::power_status(),
            security: security::collect(),
            events: events::recent_events(EVENT_MAX_PER_CHANNEL, EVENT_LOOKBACK_HOURS),
            event_kb,
            event_filter: String::new(),
            event_level: EventLevelFilter::All,
            settings_dir,
            theme_path,
            engine,
            validation,
            rx,
            latest: None,
            health: RuleEvaluationResult::default(),
            history: History::default(),
            specs: system::system_specs(),
            startup_items: startup::list_startup_items(),
            nav: NavState::default(),
            theme,
            show_colors: false,
            process_filter: String::new(),
            process_sort: ProcessSort::Cpu,
            service_filter: ServiceStateFilter::All,
            services_failed_only: false,
            last_update: None,
            sample_count: 0,
        }
    }

    fn absorb_latest(&mut self) {
        let mut newest = None;
        for m in self.rx.try_iter() {
            newest = Some(m);
        }
        let Some(m) = newest else { return };
        self.history.push(m.cpu_percent as f32, m.mem_percent as f32);
        self.engine.set_history(Some(HistorySnapshot {
            cpu: self.history.cpu_f64(),
            ram: self.history.ram_f64(),
            disk: Vec::new(),
            poll_interval_seconds: 1.0,
        }));
        let (bag, unavailable) = build_metric_bag(&m);
        self.health = self.engine.evaluate(&bag, &unavailable);
        self.last_update = Some(m.sampled_at);
        self.sample_count += 1;
        self.latest = Some(m);
    }

    fn ui_top(&mut self, ctx: &egui::Context, p: &Palette) {
        let accent = accent_for(p);
        let current = self.nav.current();
        egui::TopBottomPanel::top("nav")
            .frame(
                egui::Frame::none()
                    .fill(c(p.bg_panel))
                    .inner_margin(egui::Margin::symmetric(14.0, 8.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Task Manager Plus")
                            .strong()
                            .size(16.0)
                            .color(c(p.text_primary)),
                    );
                    ui.add_space(10.0);
                    for g in GROUPS {
                        let selected = current.group == g.name;
                        let button = egui::Button::new(
                            RichText::new(g.name)
                                .strong()
                                .color(if selected { c(p.bg) } else { c(p.text_secondary) }),
                        )
                        .fill(if selected { c(accent) } else { c(p.bg_elevated) })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if selected { c(accent) } else { c(p.border) },
                        ))
                        .rounding(16.0);
                        if ui.add(button).clicked() {
                            self.nav.select_group(g.name);
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if self.show_colors { "Close Colors" } else { "Colors" };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(label).color(c(p.text_primary)))
                                    .fill(c(p.bg_elevated))
                                    .stroke(Stroke::new(1.0_f32, c(p.border)))
                                    .rounding(6.0),
                            )
                            .clicked()
                        {
                            self.show_colors = !self.show_colors;
                        }
                        ui.label(
                            RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(c(p.text_tertiary)),
                        );
                    });
                });
                if let Some(g) = group(current.group) {
                    if g.tabs.len() > 1 {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            for tab in g.tabs {
                                let selected = tab.leaf == current.leaf;
                                let text = RichText::new(tab.leaf).color(if selected {
                                    c(p.text_primary)
                                } else {
                                    c(p.text_secondary)
                                });
                                let button = egui::Button::new(text)
                                    .fill(if selected {
                                        c(p.bg_elevated)
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .stroke(if selected {
                                        Stroke::new(1.0_f32, c(accent))
                                    } else {
                                        Stroke::NONE
                                    })
                                    .rounding(4.0);
                                if ui.add(button).clicked() {
                                    self.nav.select_tab_by_name(tab.leaf);
                                }
                            }
                        });
                    }
                }
            });
    }

    fn ui_colors_panel(&mut self, ctx: &egui::Context, p: &Palette) {
        if !self.show_colors {
            return;
        }
        let mut changed = false;
        egui::SidePanel::right("colors_panel")
            .resizable(false)
            .default_width(250.0)
            .frame(
                egui::Frame::none()
                    .fill(c(p.bg_panel))
                    .inner_margin(egui::Margin::same(14.0)),
            )
            .show(ctx, |ui| {
                ui.label(RichText::new("Colors").strong().size(16.0).color(c(p.text_primary)));
                ui.add_space(8.0);
                ui.label(RichText::new("Theme family").color(c(p.text_secondary)));
                egui::ComboBox::from_id_source("theme_mode")
                    .selected_text(self.theme.mode.clone())
                    .show_ui(ui, |ui| {
                        for mode in THEME_MODES {
                            if ui
                                .selectable_value(&mut self.theme.mode, mode.to_string(), mode)
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.add_space(6.0);
                if ui
                    .add(egui::Slider::new(&mut self.theme.saturation, 0.0..=2.0).text("Saturation"))
                    .changed()
                {
                    changed = true;
                }
                if ui
                    .checkbox(&mut self.theme.color_blind_safe, "Color-blind-safe alerts")
                    .changed()
                {
                    changed = true;
                }
                if ui.button("Reset to Dark").clicked() {
                    self.theme = ThemeConfig::default();
                    changed = true;
                }
                ui.separator();
                ui.label(RichText::new("Palette").color(c(p.text_secondary)));
                egui::Grid::new("palette_grid")
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        for (name, color) in [
                            ("Bg", p.bg),
                            ("BgPanel", p.bg_panel),
                            ("BgElevated", p.bg_elevated),
                            ("Border", p.border),
                            ("TextPrimary", p.text_primary),
                            ("TextSecondary", p.text_secondary),
                            ("TextTertiary", p.text_tertiary),
                            ("Success", p.success),
                            ("Warning", p.warning),
                            ("Danger", p.danger),
                        ] {
                            ui.label(RichText::new(name).size(12.0).color(c(p.text_secondary)));
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(16.0, 16.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(rect, 3.0, c(color));
                                ui.label(
                                    RichText::new(color.to_hex())
                                        .size(12.0)
                                        .monospace()
                                        .color(c(p.text_primary)),
                                );
                            });
                            ui.end_row();
                        }
                    });
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("Settings: {}", self.settings_dir.display()))
                        .size(11.0)
                        .color(c(p.text_tertiary)),
                );
            });
        if changed {
            self.theme.save(&self.theme_path);
            apply_theme(ctx, &self.theme);
        }
    }

    fn ui_bottom(&self, ctx: &egui::Context, p: &Palette) {
        egui::TopBottomPanel::bottom("status")
            .frame(
                egui::Frame::none()
                    .fill(c(p.bg_panel))
                    .inner_margin(egui::Margin::symmetric(14.0, 5.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (proc_count, svc_count, failed) = match &self.latest {
                        Some(m) => (m.processes.len(), m.services.len(), m.services_failed_count),
                        None => (0, 0, 0),
                    };
                    ui.label(
                        RichText::new(format!(
                            "{proc_count} processes · {svc_count} services ({failed} failed) · {} samples",
                            self.sample_count
                        ))
                        .size(12.0)
                        .color(c(p.text_secondary)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let when = self
                            .last_update
                            .map(|t| t.format("%H:%M:%S UTC").to_string())
                            .unwrap_or_else(|| "waiting for first sample".to_string());
                        ui.label(
                            RichText::new(format!("Updated {when}"))
                                .size(12.0)
                                .color(c(p.text_tertiary)),
                        );
                    });
                });
            });
    }

    fn ui_summary(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
                ui.label("Collecting live metrics...");
            });
            return;
        };
        let accent = accent_for(p);
        let cpu_points: Vec<f32> = self.history.cpu.iter().copied().collect();
        let ram_points: Vec<f32> = self.history.ram.iter().copied().collect();

        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "CPU",
                        &format!("{:.1}%", m.cpu_percent),
                        &format!("{:.2} GHz", m.cpu_clock_ghz),
                        accent,
                        Some(&cpu_points),
                    );
                    tile(
                        ui,
                        p,
                        "Memory",
                        &format!("{:.1}%", m.mem_percent),
                        &format!(
                            "{} free of {}",
                            format_bytes_measured(m.available_memory_bytes as f64),
                            format_bytes_measured(m.total_memory_bytes as f64)
                        ),
                        Rgba::rgb(0xB1, 0x8C, 0xFF),
                        Some(&ram_points),
                    );
                    let failed = m.services_failed_count;
                    tile(
                        ui,
                        p,
                        "Services",
                        &format!("{failed} failed"),
                        &format!("{} total services", m.services.len()),
                        if failed > 0 { p.danger } else { p.success },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Network",
                        &format!("{} down", format_byte_rate(m.network_receive_bps)),
                        &format!("{} up", format_byte_rate(m.network_send_bps)),
                        p.success,
                        None,
                    );
                    let worst = m
                        .volumes
                        .iter()
                        .max_by(|a, b| a.percent_used.partial_cmp(&b.percent_used).unwrap_or(std::cmp::Ordering::Equal));
                    let (disk_value, disk_sub, disk_color) = match worst {
                        Some(v) => (
                            format!("{:.1}% used", v.percent_used),
                            format!(
                                "{} · {} free of {}",
                                v.primary,
                                format_bytes_measured(v.available_bytes as f64),
                                format_bytes_measured(v.total_bytes as f64)
                            ),
                            if v.percent_used >= 90.0 { p.danger } else { p.warning },
                        ),
                        None => ("Unknown".to_string(), "no volumes".to_string(), p.text_tertiary),
                    };
                    tile(ui, p, "Storage", &disk_value, &disk_sub, disk_color, None);
                    tile(
                        ui,
                        p,
                        "System",
                        if m.reboot_pending { "Restart due" } else { "No restart due" },
                        &format!(
                            "Defender {}{}",
                            if m.defender_running { "running" } else { "not running" },
                            if m.defender_running {
                                format!(" ({:.1}%)", m.defender_cpu_percent)
                            } else {
                                String::new()
                            }
                        ),
                        if m.reboot_pending { p.warning } else { p.success },
                        None,
                    );
                });

                ui.add_space(12.0);
                self.ui_health_card(ui, p);
                ui.add_space(12.0);
                self.ui_top_processes(ui, p, &m);
            });
    }

    fn ui_health_card(&self, ui: &mut egui::Ui, p: &Palette) {
        let enabled = self.engine.rules().iter().filter(|r| r.enabled).count();
        let checked = enabled.saturating_sub(self.health.could_not_check.len());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Health Check")
                    .strong()
                    .size(16.0)
                    .color(c(p.text_primary)),
            );
            ui.label(
                RichText::new(format!(
                    "{} checked · {} finding(s) · {} suppressed · {} could not check",
                    checked,
                    self.health.findings.len(),
                    self.health.suppressed.len(),
                    self.health.could_not_check.len()
                ))
                .size(12.0)
                .color(c(p.text_secondary)),
            );
        });
        for warning in &self.validation {
            for w in &warning.warnings {
                ui.label(
                    RichText::new(format!("Rule pack warning ({}): {w}", warning.file_name))
                        .size(12.0)
                        .color(c(p.warning)),
                );
            }
        }
        ui.add_space(4.0);

        if self.health.findings.is_empty() {
            ui.label(
                RichText::new("No findings from the enabled rules.")
                    .color(c(p.success)),
            );
        } else {
            let mut findings: Vec<&HealthIssue> = self.health.findings.iter().collect();
            findings.sort_by_key(|f| std::cmp::Reverse(f.severity));
            for issue in findings {
                let (sev_label, sev_color) = match issue.severity {
                    RuleSeverity::High => ("HIGH", p.danger),
                    RuleSeverity::Medium => ("MEDIUM", p.warning),
                    RuleSeverity::Low => ("LOW", p.text_secondary),
                    RuleSeverity::Info => ("INFO", p.text_secondary),
                };
                egui::Frame::none()
                    .fill(c(p.bg_panel))
                    .stroke(Stroke::new(1.0_f32, c(p.border)))
                    .rounding(8.0)
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(sev_label).strong().color(c(sev_color)));
                            ui.label(
                                RichText::new(issue.title.as_deref().unwrap_or("Finding"))
                                    .strong()
                                    .color(c(p.text_primary)),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}% confidence",
                                    issue.confidence_word(),
                                    issue.confidence
                                ))
                                .size(12.0)
                                .color(c(p.text_tertiary)),
                            );
                        });
                        ui.label(RichText::new(&issue.message).color(c(p.text_primary)));
                        if let Some(impact) = &issue.impact_text {
                            ui.label(
                                RichText::new(format!("Impact: {impact}"))
                                    .size(12.0)
                                    .color(c(p.text_secondary)),
                            );
                        }
                        if let Some(counter) = &issue.counter_evidence {
                            ui.label(
                                RichText::new(format!("Could also be: {counter}"))
                                    .size(12.0)
                                    .color(c(p.text_secondary)),
                            );
                        }
                        if !issue.evidence.is_empty() {
                            let parts: Vec<String> = issue
                                .evidence
                                .iter()
                                .map(|e| format!("{} = {}", e.label, e.value))
                                .collect();
                            ui.label(
                                RichText::new(format!("Evidence: {}", parts.join("; ")))
                                    .size(12.0)
                                    .color(c(p.text_tertiary)),
                            );
                        }
                        if let Some(actions) = issue.action_ids.as_ref().filter(|a| !a.is_empty()) {
                            ui.label(
                                RichText::new(format!("Suggested actions: {}", actions.join(", ")))
                                    .size(12.0)
                                    .color(c(p.text_tertiary)),
                            );
                        }
                    });
                ui.add_space(4.0);
            }
        }

        if !self.health.could_not_check.is_empty() {
            egui::CollapsingHeader::new(format!(
                "Could not check ({})",
                self.health.could_not_check.len()
            ))
            .default_open(false)
            .show(ui, |ui| {
                for info in &self.health.could_not_check {
                    ui.label(
                        RichText::new(format!(
                            "{} ({}): needs {}",
                            info.title,
                            info.rule_id,
                            info.unavailable_metrics.join(", ")
                        ))
                        .size(12.0)
                        .color(c(p.text_secondary)),
                    );
                }
            });
        }
        if !self.health.suppressed.is_empty() {
            egui::CollapsingHeader::new(format!(
                "Suppressed findings ({})",
                self.health.suppressed.len()
            ))
            .default_open(false)
            .show(ui, |ui| {
                for issue in &self.health.suppressed {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            issue.title.as_deref().unwrap_or("Finding"),
                            issue.message
                        ))
                        .size(12.0)
                        .color(c(p.text_secondary)),
                    );
                }
            });
        }
    }

    fn ui_top_processes(&self, ui: &mut egui::Ui, p: &Palette, m: &LiveMetrics) {
        ui.label(
            RichText::new("Top processes by CPU")
                .strong()
                .size(15.0)
                .color(c(p.text_primary)),
        );
        let top = filter_and_sort_processes(&m.processes, "", ProcessSort::Cpu);
        table_card(ui, p, |ui| {
            egui::Grid::new("summary_top_processes")
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for h in ["PID", "Name", "CPU %", "Memory", "Status"] {
                        ui.label(RichText::new(h).strong().size(12.0).color(c(p.text_secondary)));
                    }
                    ui.end_row();
                    for r in top.iter().take(8) {
                        ui.label(RichText::new(r.pid.to_string()).monospace());
                        ui.label(RichText::new(shorten(&r.name, 34)).color(c(p.text_primary)));
                        ui.label(RichText::new(format!("{:.1}", r.cpu_percent)).monospace());
                        ui.label(
                            RichText::new(format_bytes_measured(r.memory_bytes as f64)).monospace(),
                        );
                        ui.label(RichText::new(&r.status).color(c(p.text_secondary)));
                        ui.end_row();
                    }
                });
        });
    }

    fn ui_processes(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
            });
            return;
        };
        let accent = accent_for(p);
        let filter = self.process_filter.clone();
        let sort = self.process_sort;
        let rows = filter_and_sort_processes(&m.processes, &filter, sort);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Filter").color(c(p.text_secondary)));
            ui.add(
                egui::TextEdit::singleline(&mut self.process_filter)
                    .desired_width(180.0)
                    .hint_text("name or path"),
            );
            ui.separator();
            ui.label(RichText::new("Sort").color(c(p.text_secondary)));
            for (label, value) in [
                ("CPU", ProcessSort::Cpu),
                ("Memory", ProcessSort::Memory),
                ("Name", ProcessSort::Name),
                ("PID", ProcessSort::Pid),
            ] {
                let selected = self.process_sort == value;
                if ui
                    .selectable_label(
                        selected,
                        RichText::new(label).color(if selected {
                            c(accent)
                        } else {
                            c(p.text_secondary)
                        }),
                    )
                    .clicked()
                {
                    self.process_sort = value;
                }
            }
            ui.separator();
            ui.label(
                RichText::new(format!("{} shown of {}", rows.len(), m.processes.len()))
                    .size(12.0)
                    .color(c(p.text_tertiary)),
            );
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                table_card(ui, p, |ui| {
                    egui::Grid::new("process_table")
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["PID", "Name", "CPU %", "Memory", "Status", "Path"] {
                                ui.label(
                                    RichText::new(h).strong().size(12.0).color(c(p.text_secondary)),
                                );
                            }
                            ui.end_row();
                            for r in &rows {
                                ui.label(RichText::new(r.pid.to_string()).monospace());
                                ui.label(RichText::new(shorten(&r.name, 34)).color(c(p.text_primary)));
                                ui.label(RichText::new(format!("{:.1}", r.cpu_percent)).monospace());
                                ui.label(
                                    RichText::new(format_bytes_measured(r.memory_bytes as f64))
                                        .monospace(),
                                );
                                ui.label(RichText::new(&r.status).size(12.0).color(c(p.text_secondary)));
                                let path = r.exe.as_deref().unwrap_or("");
                                ui.label(
                                    RichText::new(shorten(path, 78))
                                        .size(12.0)
                                        .color(c(p.text_tertiary)),
                                );
                                ui.end_row();
                            }
                        });
                });
            });
    }

    fn ui_services(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
            });
            return;
        };
        let accent = accent_for(p);
        let filter = self.service_filter;
        let failed_only = self.services_failed_only;
        let rows: Vec<_> = m
            .services
            .iter()
            .filter(|s| filter.matches(&s.state) && (!failed_only || s.failed_to_start))
            .collect();

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("State").color(c(p.text_secondary)));
            for value in ServiceStateFilter::ALL {
                let selected = self.service_filter == value;
                if ui
                    .selectable_label(
                        selected,
                        RichText::new(value.label()).color(if selected {
                            c(accent)
                        } else {
                            c(p.text_secondary)
                        }),
                    )
                    .clicked()
                {
                    self.service_filter = value;
                }
            }
            ui.separator();
            ui.checkbox(
                &mut self.services_failed_only,
                RichText::new("Failed to start only").color(c(p.text_secondary)),
            );
            ui.separator();
            ui.label(
                RichText::new(format!("{} shown of {}", rows.len(), m.services.len()))
                    .size(12.0)
                    .color(c(p.text_tertiary)),
            );
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                table_card(ui, p, |ui| {
                    egui::Grid::new("service_table")
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["Service", "Display name", "State", "Start", "PID", "Binary"] {
                                ui.label(
                                    RichText::new(h).strong().size(12.0).color(c(p.text_secondary)),
                                );
                            }
                            ui.end_row();
                            for s in &rows {
                                ui.label(
                                    RichText::new(shorten(&s.service_name, 30))
                                        .monospace()
                                        .color(c(p.text_primary)),
                                );
                                let name_color =
                                    if s.failed_to_start { p.danger } else { p.text_primary };
                                ui.label(
                                    RichText::new(shorten(&s.display_name, 38)).color(c(name_color)),
                                );
                                let state_color = if s.state == "Running" {
                                    p.success
                                } else if s.failed_to_start {
                                    p.danger
                                } else {
                                    p.text_secondary
                                };
                                ui.label(RichText::new(&s.state).color(c(state_color)));
                                ui.label(
                                    RichText::new(&s.start_type)
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                );
                                ui.label(
                                    RichText::new(
                                        s.pid.map(|x| x.to_string()).unwrap_or_else(|| "-".into()),
                                    )
                                    .monospace(),
                                );
                                ui.label(
                                    RichText::new(shorten(&s.binary_path, 60))
                                        .size(12.0)
                                        .color(c(p.text_tertiary)),
                                );
                                ui.end_row();
                            }
                        });
                });
            });
    }

    fn ui_startup(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} startup entries", self.startup_items.len()))
                    .color(c(p.text_secondary)),
            );
            if ui.button("Refresh").clicked() {
                self.startup_items = startup::list_startup_items();
            }
        });
        ui.separator();
        let items = self.startup_items.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                table_card(ui, p, |ui| {
                    egui::Grid::new("startup_table")
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["Enabled", "Name", "Source", "Command"] {
                                ui.label(
                                    RichText::new(h).strong().size(12.0).color(c(p.text_secondary)),
                                );
                            }
                            ui.end_row();
                            for item in &items {
                                ui.label(
                                    RichText::new(if item.enabled { "yes" } else { "no" })
                                        .color(if item.enabled { c(p.success) } else { c(p.danger) }),
                                );
                                ui.label(
                                    RichText::new(shorten(&item.name, 34)).color(c(p.text_primary)),
                                );
                                ui.label(
                                    RichText::new(shorten(&item.source, 24))
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                );
                                ui.label(
                                    RichText::new(shorten(&item.command, 62))
                                        .size(12.0)
                                        .color(c(p.text_tertiary)),
                                );
                                ui.end_row();
                            }
                        });
                });
            });
    }

    fn ui_system(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.specs.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("System inventory")
                            .strong()
                            .size(16.0)
                            .color(c(p.text_primary)),
                    );
                    if ui.button("Refresh").clicked() {
                        self.specs = system::system_specs();
                    }
                });
                ui.add_space(4.0);
                table_card(ui, p, |ui| {
                    egui::Grid::new("specs_grid")
                        .num_columns(2)
                        .spacing([24.0, 5.0])
                        .show(ui, |ui| {
                            let rows = [
                                ("Host", s.host_name.clone()),
                                ("OS", s.os.version_string()),
                                ("Edition", s.os.edition_id.clone()),
                                ("CPU", s.cpu_name.clone()),
                                ("Identifier", s.cpu_identifier.clone()),
                                ("Cores", format!("{} physical / {} logical", s.cpu_physical_cores, s.cpu_logical_processors)),
                                ("Rated clock", format!("{} MHz", s.cpu_rated_mhz)),
                                ("Memory", format_bytes_measured(s.total_memory_bytes as f64)),
                                ("Uptime", format_span(std::time::Duration::from_secs(s.uptime_seconds))),
                            ];
                            for (k, v) in rows {
                                ui.label(RichText::new(k).strong().size(12.0).color(c(p.text_secondary)));
                                ui.label(RichText::new(v).color(c(p.text_primary)));
                                ui.end_row();
                            }
                        });
                });
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Volumes")
                        .strong()
                        .size(15.0)
                        .color(c(p.text_primary)),
                );
                ui.add_space(4.0);
                table_card(ui, p, |ui| {
                    egui::Grid::new("volumes_grid")
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            for h in ["Drive", "Filesystem", "Used", "Free", "Total", "Dirty bit", "Removable"] {
                                ui.label(RichText::new(h).strong().size(12.0).color(c(p.text_secondary)));
                            }
                            ui.end_row();
                            for v in &s.volumes {
                                ui.label(RichText::new(&v.primary).monospace().color(c(p.text_primary)));
                                ui.label(RichText::new(&v.file_system).color(c(p.text_secondary)));
                                ui.add(
                                    egui::ProgressBar::new((v.percent_used / 100.0) as f32)
                                        .desired_width(140.0)
                                        .text(format!("{:.1}%", v.percent_used)),
                                );
                                ui.label(format_bytes_measured(v.available_bytes as f64));
                                ui.label(format_bytes_measured(v.total_bytes as f64));
                                let dirty = match v.dirty {
                                    Some(true) => ("dirty", p.danger),
                                    Some(false) => ("clean", p.success),
                                    None => ("unknown", p.text_tertiary),
                                };
                                ui.label(RichText::new(dirty.0).color(c(dirty.1)));
                                ui.label(if v.is_removable { "yes" } else { "no" });
                                ui.end_row();
                            }
                        });
                });
            });
    }

}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.absorb_latest();
        ctx.request_repaint_after(Duration::from_millis(250));

        // Ctrl+1..9 jumps to the Nth leaf tab by flat index.
        let shortcut: Option<usize> = ctx.input(|i| {
            if !i.modifiers.ctrl {
                return None;
            }
            for (idx, key) in [
                egui::Key::Num1,
                egui::Key::Num2,
                egui::Key::Num3,
                egui::Key::Num4,
                egui::Key::Num5,
                egui::Key::Num6,
                egui::Key::Num7,
                egui::Key::Num8,
                egui::Key::Num9,
            ]
            .into_iter()
            .enumerate()
            {
                if i.key_pressed(key) {
                    return Some(idx);
                }
            }
            None
        });
        if let Some(idx) = shortcut {
            self.nav.select_tab(idx);
        }

        let p = self.theme.resolve();
        self.ui_top(ctx, &p);
        self.ui_bottom(ctx, &p);
        self.ui_colors_panel(ctx, &p);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(c(p.bg))
                    .inner_margin(egui::Margin::same(14.0)),
            )
            .show(ctx, |ui| {
                let leaf = self.nav.current().leaf;
                match leaf {
                    "Summary" => self.ui_summary(ui, &p),
                    "Processes" => self.ui_processes(ui, &p),
                    "Services" => self.ui_services(ui, &p),
                    "Startup" => self.ui_startup(ui, &p),
                    "System" => self.ui_system(ui, &p),
                    "CPU" => self.ui_cpu(ui, &p),
                    "Memory" => self.ui_memory(ui, &p),
                    "Storage" => self.ui_storage(ui, &p),
                    "Network" => self.ui_network(ui, &p),
                    "GPU" => self.ui_gpu(ui, &p),
                    "Energy & Thermals" => self.ui_energy_thermals(ui, &p),
                    "Devices & Drivers" => self.ui_devices_drivers(ui, &p),
                    "Windows Health" => self.ui_windows_health(ui, &p),
                    "Troubleshoot" => self.ui_troubleshoot(ui, &p),
                    "Responsiveness" => self.ui_responsiveness(ui, &p),
                    "Stability" => self.ui_stability(ui, &p),
                    "Events" => self.ui_events(ui, &p),
                    "Security" => self.ui_security(ui, &p),
                    other => {
                        ui.centered_and_justified(|ui| {
                            ui.label(format!("Unknown tab: {other}"));
                        });
                    }
                }
            });
    }
}

/// Full-width card container for tables, so row backgrounds never appear to stop midway
/// across the window.
fn table_card<R>(
    ui: &mut egui::Ui,
    p: &Palette,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::none()
        .fill(c(p.bg_panel))
        .stroke(Stroke::new(1.0_f32, c(p.border)))
        .rounding(8.0)
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui)
        })
        .inner
}

fn tile(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    value: &str,
    sub: &str,
    color: Rgba,
    sparkline: Option<&[f32]>,
) {
    // Allocate with an explicit top-down layout: plain allocate_ui inherits the parent
    // horizontal_wrapped layout, which flowed the tile's title/value/sub sideways and made
    // them overlap.
    ui.allocate_ui_with_layout(
        egui::vec2(206.0, 130.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            egui::Frame::none()
                .fill(c(p.bg_panel))
                .stroke(Stroke::new(1.0_f32, c(p.border)))
                .rounding(10.0)
                .inner_margin(egui::Margin::same(11.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("●").color(c(color)).size(12.0));
                        ui.label(
                            RichText::new(title)
                                .size(12.0)
                                .color(c(p.text_secondary)),
                        );
                    });
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(shorten(value, 14))
                            .size(21.0)
                            .strong()
                            .monospace()
                            .color(c(p.text_primary)),
                    );
                    ui.label(
                        RichText::new(shorten(sub, 30))
                            .size(11.0)
                            .color(c(p.text_tertiary)),
                    );
                    if let Some(points) = sparkline {
                        ui.add_space(4.0);
                        draw_sparkline(ui, points, color, p, color);
                    }
                });
        },
    );
}

fn draw_sparkline(
    ui: &mut egui::Ui,
    points: &[f32],
    color: Rgba,
    p: &Palette,
    fallback: Rgba,
) {
    let (response, painter) =
        ui.allocate_painter(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
    let rect = response.rect;
    painter.rect_filled(rect, 3.0, c(p.bg_elevated));
    if points.len() < 2 {
        return;
    }
    let stroke_color = if wcag_relative_luminance(color) == 0.0 {
        c(fallback)
    } else {
        c(color)
    };
    let max_x = points.len() as f32 - 1.0;
    let pts: Vec<egui::Pos2> = points
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + rect.width() * (i as f32 / max_x);
            let y = rect.bottom() - rect.height() * (v.clamp(0.0, 100.0) / 100.0);
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(1.8_f32, stroke_color)));
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

