//! Views for the Hardware, System, Diagnostics and Security tabs.

use super::*;
use chrono::TimeZone;
use tmp_core::formatting::{format_byte_rate, format_bytes_measured, format_span};
use tmp_core::known_drivers::KnownProblemDrivers;
use tmp_sys::drivers;
use tmp_sys::gpu;
use tmp_sys::power;
use tmp_sys::security;
use tmp_sys::system::VolumeInfo;

const SAMPLE_INTERVAL_SECONDS: f32 = 0.75;
const SUSTAINED_CPU_SECONDS: f32 = 30.0;

fn heading(ui: &mut egui::Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .strong()
            .size(15.0)
            .color(c(p.text_primary)),
    );
}

fn kv_card(ui: &mut egui::Ui, p: &Palette, id: &str, rows: &[(&str, String)]) {
    table_card(ui, p, |ui| {
        egui::Grid::new(id)
            .num_columns(2)
            .spacing([24.0, 5.0])
            .show(ui, |ui| {
                for (key, value) in rows {
                    ui.label(
                        RichText::new(*key)
                            .strong()
                            .size(12.0)
                            .color(c(p.text_secondary)),
                    );
                    ui.label(RichText::new(value).color(c(p.text_primary)));
                    ui.end_row();
                }
            });
    });
}

fn flag_text(value: Option<bool>, yes: &str, no: &str) -> String {
    match value {
        Some(true) => yes.to_string(),
        Some(false) => no.to_string(),
        None => "Unknown".to_string(),
    }
}

fn flag_color(p: &Palette, value: Option<bool>) -> Rgba {
    match value {
        Some(true) => p.success,
        Some(false) => p.danger,
        None => p.text_tertiary,
    }
}

#[derive(Clone, Copy)]
enum CheckStatus {
    Good,
    Warn,
    Bad,
    Unknown,
}

impl CheckStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Good => "OK",
            Self::Warn => "WARNING",
            Self::Bad => "ISSUE",
            Self::Unknown => "UNKNOWN",
        }
    }

    fn color(self, p: &Palette) -> Rgba {
        match self {
            Self::Good => p.success,
            Self::Warn => p.warning,
            Self::Bad => p.danger,
            Self::Unknown => p.text_tertiary,
        }
    }
}

fn check_card(ui: &mut egui::Ui, p: &Palette, status: CheckStatus, title: &str, detail: &str) {
    egui::Frame::none()
        .fill(c(p.bg_panel))
        .stroke(Stroke::new(1.0_f32, c(p.border)))
        .rounding(8.0)
        .inner_margin(egui::Margin::same(10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(status.label())
                        .strong()
                        .color(c(status.color(p))),
                );
                ui.label(
                    RichText::new(title)
                        .strong()
                        .color(c(p.text_primary)),
                );
            });
            ui.label(
                RichText::new(detail)
                    .size(12.0)
                    .color(c(p.text_secondary)),
            );
        });
    ui.add_space(4.0);
}

fn volumes_table(ui: &mut egui::Ui, p: &Palette, id: &str, volumes: &[VolumeInfo]) {
    table_card(ui, p, |ui| {
        egui::Grid::new(id)
            .spacing([18.0, 6.0])
            .show(ui, |ui| {
                for h in [
                    "Drive",
                    "Filesystem",
                    "Used",
                    "Free",
                    "Total",
                    "Dirty bit",
                    "Removable",
                ] {
                    ui.label(
                        RichText::new(h)
                            .strong()
                            .size(12.0)
                            .color(c(p.text_secondary)),
                    );
                }
                ui.end_row();
                for v in volumes {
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
}

fn recent_event_meaning(kb: &EventKnowledgeBase, record: &tmp_sys::events::EventRecord) -> String {
    if let Some(entry) = kb.lookup(Some(&record.provider), record.event_id) {
        return entry.meaning.clone();
    }
    if !record.summary.is_empty() {
        return record.summary.clone();
    }
    "No knowledge-base entry".to_string()
}

impl GuiApp {
    fn refresh_drivers_snapshot(&mut self) {
        let known = KnownProblemDrivers::load(Some(&self.known_drivers_path));
        self.devices = drivers::list_devices();
        self.driver_services = drivers::list_driver_services();
        self.flagged_drivers = drivers::scan_known_problem_drivers(&known);
    }

    fn refresh_events_snapshot(&mut self) {
        self.events = events::recent_events(EVENT_MAX_PER_CHANNEL, EVENT_LOOKBACK_HOURS);
    }

    pub(crate) fn ui_cpu(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
                ui.label("Collecting live metrics...");
            });
            return;
        };
        let specs = self.specs.clone();
        let accent = accent_for(p);
        let cpu_points: Vec<f32> = self.history.cpu.iter().copied().collect();
        let cores: Vec<f32> = m.cpu_per_core_percent.iter().map(|v| *v as f32).collect();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "CPU");
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "CPU",
                        &format!("{:.1}%", m.cpu_percent),
                        &format!("{:.2} GHz current", m.cpu_clock_ghz),
                        accent,
                        Some(&cpu_points),
                    );
                    tile(
                        ui,
                        p,
                        "Physical cores",
                        &specs.cpu_physical_cores.to_string(),
                        "from system inventory",
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Logical CPUs",
                        &specs.cpu_logical_processors.to_string(),
                        "per-core usage below",
                        Rgba::rgb(0xB1, 0x8C, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Rated clock",
                        &format!("{} MHz", specs.cpu_rated_mhz),
                        &format!("current {:.2} GHz", m.cpu_clock_ghz),
                        p.success,
                        None,
                    );
                });
                ui.add_space(10.0);
                heading(ui, p, "Per-core usage");
                if cores.is_empty() {
                    ui.label(
                        RichText::new("Per-core usage is not available from the sampler.")
                            .color(c(p.text_secondary)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("cpu_cores_grid")
                            .num_columns(2)
                            .spacing([16.0, 4.0])
                            .show(ui, |ui| {
                                for (index, usage) in cores.iter().enumerate() {
                                    ui.label(
                                        RichText::new(format!("CPU {index}"))
                                            .monospace()
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.add(
                                        egui::ProgressBar::new((*usage / 100.0).clamp(0.0, 1.0))
                                            .desired_width(260.0)
                                            .text(format!("{usage:.1}%")),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                }
                ui.add_space(10.0);
                kv_card(
                    ui,
                    p,
                    "cpu_specs_grid",
                    &[
                        ("Name", specs.cpu_name.clone()),
                        ("Identifier", specs.cpu_identifier.clone()),
                        (
                            "Physical cores",
                            specs.cpu_physical_cores.to_string(),
                        ),
                        (
                            "Logical processors",
                            specs.cpu_logical_processors.to_string(),
                        ),
                        ("Rated clock", format!("{} MHz", specs.cpu_rated_mhz)),
                        ("Current clock", format!("{:.2} GHz", m.cpu_clock_ghz)),
                    ],
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Temperature is not collected in this build; see Energy & Thermals.",
                    )
                    .size(12.0)
                    .color(c(p.text_tertiary)),
                );
            });
    }

    pub(crate) fn ui_memory(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
                ui.label("Collecting live metrics...");
            });
            return;
        };
        let ram_points: Vec<f32> = self.history.ram.iter().copied().collect();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Memory");
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Memory used",
                        &format!("{:.1}%", m.mem_percent),
                        &format!("{:.1}% available", m.mem_available_percent),
                        Rgba::rgb(0xB1, 0x8C, 0xFF),
                        Some(&ram_points),
                    );
                    tile(
                        ui,
                        p,
                        "Used RAM",
                        &format_bytes_measured(m.used_memory_bytes as f64),
                        &format!("of {}", format_bytes_measured(m.total_memory_bytes as f64)),
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Available RAM",
                        &format_bytes_measured(m.available_memory_bytes as f64),
                        &format!("{:.1}% free", m.mem_available_percent),
                        p.success,
                        None,
                    );
                    let page = match m.page_file_percent {
                        Some(v) => format!("{v:.1}%"),
                        None => "Unknown".to_string(),
                    };
                    tile(
                        ui,
                        p,
                        "Page file",
                        &page,
                        &format!("{:.2} GB committed", m.committed_gb),
                        if m.page_file_percent.is_some_and(|v| v >= 90.0) {
                            p.danger
                        } else {
                            p.warning
                        },
                        None,
                    );
                });
                ui.add_space(8.0);
                ui.add(
                    egui::ProgressBar::new((m.mem_percent / 100.0).clamp(0.0, 1.0) as f32)
                        .desired_width(ui.available_width())
                        .text(format!(
                            "{} used of {}",
                            format_bytes_measured(m.used_memory_bytes as f64),
                            format_bytes_measured(m.total_memory_bytes as f64)
                        )),
                );
                ui.add_space(10.0);
                let hard_faults = match m.hard_faults_per_sec {
                    Some(v) => format!("{v:.1} / sec"),
                    None => "Unknown".to_string(),
                };
                kv_card(
                    ui,
                    p,
                    "memory_details_grid",
                    &[
                        (
                            "Total RAM",
                            format_bytes_measured(m.total_memory_bytes as f64),
                        ),
                        (
                            "Used RAM",
                            format_bytes_measured(m.used_memory_bytes as f64),
                        ),
                        (
                            "Available RAM",
                            format_bytes_measured(m.available_memory_bytes as f64),
                        ),
                        (
                            "Page file",
                            match m.page_file_percent {
                                Some(v) => format!("{v:.1}% used"),
                                None => "Unknown".to_string(),
                            },
                        ),
                        (
                            "Committed (RAM + page file)",
                            format!("{:.2} GB", m.committed_gb),
                        ),
                        ("Hard faults", hard_faults),
                    ],
                );
                if m.page_file_percent.is_none() || m.hard_faults_per_sec.is_none() {
                    ui.add_space(6.0);
                    let missing = if m.page_file_percent.is_none() && m.hard_faults_per_sec.is_none() {
                        "Page file usage and hard faults/sec"
                    } else if m.page_file_percent.is_none() {
                        "Page file usage"
                    } else {
                        "Hard faults/sec"
                    };
                    ui.label(
                        RichText::new(format!(
                            "{missing} could not be read on this machine; the matching health rules show under Could not check."
                        ))
                        .size(12.0)
                        .color(c(p.text_tertiary)),
                    );
                }
            });
    }

    pub(crate) fn ui_storage(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let volumes = self
            .latest
            .as_ref()
            .map(|m| m.volumes.clone())
            .unwrap_or_else(|| self.specs.volumes.clone());
        let latest = self.latest.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Storage");
                let worst = volumes.iter().max_by(|a, b| {
                    a.percent_used
                        .partial_cmp(&b.percent_used)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                let (worst_value, worst_sub, worst_color) = match worst {
                    Some(v) => (
                        format!("{:.1}%", v.percent_used),
                        format!("{} of {}", v.primary, format_bytes_measured(v.total_bytes as f64)),
                        if v.percent_used >= 90.0 {
                            p.danger
                        } else {
                            p.warning
                        },
                    ),
                    None => ("Unknown".to_string(), "no volumes".to_string(), p.text_tertiary),
                };
                let dirty_value = match latest.as_ref().and_then(|m| m.any_dirty) {
                    Some(true) => "Dirty".to_string(),
                    Some(false) => "Clean".to_string(),
                    None => "Unknown".to_string(),
                };
                let dirty_sub = match &latest {
                    Some(m) if !m.dirty_label.is_empty() => format!("{} needs chkdsk", m.dirty_label),
                    Some(_) => "fixed volumes checked".to_string(),
                    None => "waiting for sample".to_string(),
                };
                let disk_busy = match latest.as_ref().and_then(|m| m.disk_percent) {
                    Some(v) => format!("{v:.1}%"),
                    None => "Unknown".to_string(),
                };
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Worst volume",
                        &worst_value,
                        &worst_sub,
                        worst_color,
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Volumes",
                        &volumes.len().to_string(),
                        "local and removable drives",
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Dirty bit",
                        &dirty_value,
                        &dirty_sub,
                        match latest.as_ref().and_then(|m| m.any_dirty) {
                            Some(true) => p.danger,
                            Some(false) => p.success,
                            None => p.text_tertiary,
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Disk busy",
                        &disk_busy,
                        "PDH counter not collected",
                        p.text_tertiary,
                        None,
                    );
                });
                ui.add_space(10.0);
                volumes_table(ui, p, "storage_volumes_grid", &volumes);
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "SMART/NVMe drive health and live disk busy percent are not collected in this build; those health rules stay under Could not check.",
                    )
                    .size(12.0)
                    .color(c(p.text_tertiary)),
                );
            });
    }

    pub(crate) fn ui_network(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
                ui.label("Collecting live metrics...");
            });
            return;
        };
        let interfaces = m.network_interfaces.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Network");
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Down",
                        &format_byte_rate(m.network_receive_bps),
                        "current receive rate",
                        p.success,
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Up",
                        &format_byte_rate(m.network_send_bps),
                        "current send rate",
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Interfaces",
                        &interfaces.len().to_string(),
                        "reported by the network table",
                        Rgba::rgb(0xB1, 0x8C, 0xFF),
                        None,
                    );
                    let errors_value = match m.network_has_errors {
                        Some(true) => "Detected".to_string(),
                        Some(false) => "None".to_string(),
                        None => "Unknown".to_string(),
                    };
                    tile(
                        ui,
                        p,
                        "Adapter errors",
                        &errors_value,
                        "error counters not collected",
                        flag_color(p, m.network_has_errors.map(|v| !v)),
                        None,
                    );
                });
                ui.add_space(10.0);
                heading(ui, p, "Interfaces");
                if interfaces.is_empty() {
                    ui.label(
                        RichText::new("No network interfaces were reported.")
                            .color(c(p.text_secondary)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("network_interfaces_grid")
                            .spacing([16.0, 5.0])
                            .show(ui, |ui| {
                                for h in [
                                    "Interface",
                                    "MAC",
                                    "Down",
                                    "Up",
                                    "Total received",
                                    "Total sent",
                                ] {
                                    ui.label(
                                        RichText::new(h)
                                            .strong()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.end_row();
                                for iface in &interfaces {
                                    ui.label(
                                        RichText::new(shorten(&iface.name, 30))
                                            .monospace()
                                            .color(c(p.text_primary)),
                                    );
                                    ui.label(
                                        RichText::new(&iface.mac_address)
                                            .monospace()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(format_byte_rate(iface.receive_bps));
                                    ui.label(format_byte_rate(iface.send_bps));
                                    ui.label(format_bytes_measured(
                                        iface.total_received_bytes as f64,
                                    ));
                                    ui.label(format_bytes_measured(
                                        iface.total_transmitted_bytes as f64,
                                    ));
                                    ui.end_row();
                                }
                            });
                    });
                }
                if m.network_has_errors.is_none() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "Adapter error counters are not collected in this build, so the network error health rule shows under Could not check.",
                        )
                        .size(12.0)
                        .color(c(p.text_tertiary)),
                    );
                }
            });
    }

    pub(crate) fn ui_gpu(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.gpu_adapters = gpu::list_gpu_adapters();
        }
        let adapters = self.gpu_adapters.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "GPU");
                ui.label(
                    RichText::new(format!("{} display adapter(s)", adapters.len()))
                        .size(12.0)
                        .color(c(p.text_secondary)),
                );
                ui.add_space(8.0);
                if adapters.is_empty() {
                    ui.label(
                        RichText::new("No display adapters were found in the registry display class.")
                            .color(c(p.text_secondary)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("gpu_adapters_grid")
                            .spacing([16.0, 5.0])
                            .show(ui, |ui| {
                                for h in [
                                    "Adapter",
                                    "Vendor",
                                    "Driver version",
                                    "Driver date",
                                    "Driver key",
                                ] {
                                    ui.label(
                                        RichText::new(h)
                                            .strong()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.end_row();
                                for adapter in &adapters {
                                    ui.label(
                                        RichText::new(shorten(&adapter.name, 36))
                                            .color(c(p.text_primary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&adapter.vendor, 24))
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(&adapter.driver_version)
                                            .monospace()
                                            .size(12.0),
                                    );
                                    ui.label(
                                        RichText::new(&adapter.driver_date)
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(&adapter.driver_key)
                                            .monospace()
                                            .size(12.0)
                                            .color(c(p.text_tertiary)),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                }
                ui.add_space(10.0);
                heading(ui, p, "Live GPU metrics");
                kv_card(
                    ui,
                    p,
                    "gpu_live_grid",
                    &[
                        ("Utilization", "Unknown".to_string()),
                        ("Dedicated VRAM used", "Unknown".to_string()),
                        ("Temperature", "Unknown".to_string()),
                    ],
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "GPU performance counters and temperature sensors are not collected in this build.",
                    )
                    .size(12.0)
                    .color(c(p.text_tertiary)),
                );
            });
    }

    pub(crate) fn ui_energy_thermals(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.power = power::power_status();
        }
        let power = self.power.clone();
        let latest = self.latest.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Energy & Thermals");
                let source = match power.ac_online {
                    Some(true) => ("AC power".to_string(), p.success),
                    Some(false) => ("On battery".to_string(), p.warning),
                    None => ("Unknown".to_string(), p.text_tertiary),
                };
                let battery = if !power.battery_present {
                    "No battery".to_string()
                } else {
                    match power.battery_percent {
                        Some(percent) => format!("{percent}%"),
                        None => "Unknown".to_string(),
                    }
                };
                let charging = if power.battery_present {
                    flag_text(power.charging, "Charging", "Not charging")
                } else {
                    "No battery".to_string()
                };
                let cpu_load = latest
                    .as_ref()
                    .map(|m| format!("{:.1}%", m.cpu_percent))
                    .unwrap_or_else(|| "Collecting".to_string());
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Power source",
                        &source.0,
                        "AC line status",
                        source.1,
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Battery",
                        &battery,
                        if power.battery_present {
                            "reported charge"
                        } else {
                            "no battery detected"
                        },
                        Rgba::rgb(0xB1, 0x8C, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Charging",
                        &charging,
                        if power.battery_present {
                            "battery charging flag"
                        } else {
                            "no battery detected"
                        },
                        if power.battery_present {
                            p.success
                        } else {
                            p.text_tertiary
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "CPU load",
                        &cpu_load,
                        "current load",
                        accent_for(p),
                        None,
                    );
                });
                ui.add_space(10.0);
                heading(ui, p, "Power");
                kv_card(
                    ui,
                    p,
                    "power_details_grid",
                    &[
                        (
                            "AC line",
                            flag_text(power.ac_online, "Online", "Offline"),
                        ),
                        (
                            "Battery present",
                            if power.battery_present {
                                "yes".to_string()
                            } else {
                                "no".to_string()
                            },
                        ),
                        ("Battery level", battery),
                        (
                            "Charging",
                            if power.battery_present {
                                flag_text(power.charging, "yes", "no")
                            } else {
                                "No battery".to_string()
                            },
                        ),
                        (
                            "Active power plan",
                            power
                                .active_power_plan
                                .clone()
                                .unwrap_or_else(|| "Unknown".to_string()),
                        ),
                    ],
                );
                ui.add_space(10.0);
                heading(ui, p, "Thermals");
                kv_card(
                    ui,
                    p,
                    "thermal_details_grid",
                    &[
                        ("CPU package temperature", "Unknown".to_string()),
                        ("Fan / dead-fan detection", "Unknown".to_string()),
                        (
                            "Thermal sensor backend",
                            "Not included in this build".to_string(),
                        ),
                    ],
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Temperature and fan sensors are not available in this build, so thermal health rules show under Could not check instead of being marked clean.",
                    )
                    .size(12.0)
                    .color(c(p.text_tertiary)),
                );
            });
    }

    pub(crate) fn ui_devices_drivers(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.refresh_drivers_snapshot();
        }
        let devices = self.devices.clone();
        let services = self.driver_services.clone();
        let flagged = self.flagged_drivers.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Devices & Drivers");
                ui.label(
                    RichText::new(format!(
                        "{} present device(s) · {} installed kernel driver(s) · {} known-problem file match(es)",
                        devices.len(),
                        services.len(),
                        flagged.len()
                    ))
                    .size(12.0)
                    .color(c(p.text_secondary)),
                );
                ui.add_space(8.0);

                heading(ui, p, "Present devices");
                if devices.is_empty() {
                    ui.label(
                        RichText::new("No present devices were enumerated.")
                            .color(c(p.text_secondary)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("devices_grid")
                            .spacing([16.0, 4.0])
                            .show(ui, |ui| {
                                for h in ["Class", "Manufacturer", "Description", "Driver key"] {
                                    ui.label(
                                        RichText::new(h)
                                            .strong()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.end_row();
                                for device in &devices {
                                    ui.label(
                                        RichText::new(shorten(&device.class, 22))
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&device.manufacturer, 26))
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&device.description, 46))
                                            .color(c(p.text_primary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(
                                            device.driver_key.as_deref().unwrap_or("-"),
                                            42,
                                        ))
                                        .monospace()
                                        .size(12.0)
                                        .color(c(p.text_tertiary)),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                }

                ui.add_space(12.0);
                heading(ui, p, "Known-problem driver files");
                if flagged.is_empty() {
                    ui.label(
                        RichText::new(
                            "No files in System32\\drivers matched the known-problem driver list.",
                        )
                        .color(c(p.success)),
                    );
                } else {
                    ui.label(
                        RichText::new(
                            "A file-name/version match is a quick flag worth a manual check, not a verdict.",
                        )
                        .size(12.0)
                        .color(c(p.text_tertiary)),
                    );
                    ui.add_space(4.0);
                    for driver in &flagged {
                        egui::Frame::none()
                            .fill(c(p.bg_panel))
                            .stroke(Stroke::new(1.0_f32, c(p.border)))
                            .rounding(8.0)
                            .inner_margin(egui::Margin::same(10.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(&driver.file_name)
                                            .strong()
                                            .monospace()
                                            .color(c(p.warning)),
                                    );
                                    ui.label(
                                        RichText::new(
                                            driver
                                                .file_version
                                                .as_deref()
                                                .unwrap_or("version unknown"),
                                        )
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&driver.category, 44))
                                            .size(12.0)
                                            .color(c(p.text_tertiary)),
                                    );
                                });
                                if let Some(bounds) = &driver.version_bounds {
                                    ui.label(
                                        RichText::new(format!("Listed version range: {bounds}"))
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.label(
                                    RichText::new(shorten(&driver.description, 180))
                                        .size(12.0)
                                        .color(c(p.text_primary)),
                                );
                                ui.label(
                                    RichText::new(shorten(&driver.path, 90))
                                        .size(11.0)
                                        .color(c(p.text_tertiary)),
                                );
                                if let Some(url) = &driver.evidence_url {
                                    ui.label(
                                        RichText::new(url)
                                            .size(11.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                            });
                        ui.add_space(4.0);
                    }
                }

                ui.add_space(12.0);
                heading(ui, p, "Installed kernel drivers");
                if services.is_empty() {
                    ui.label(
                        RichText::new("No kernel driver services were read from the registry.")
                            .color(c(p.text_secondary)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("driver_services_grid")
                            .spacing([16.0, 4.0])
                            .show(ui, |ui| {
                                for h in [
                                    "Service",
                                    "Display name",
                                    "Start",
                                    "File",
                                    "Image path",
                                ] {
                                    ui.label(
                                        RichText::new(h)
                                            .strong()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.end_row();
                                for driver in &services {
                                    ui.label(
                                        RichText::new(shorten(&driver.name, 28))
                                            .monospace()
                                            .color(c(p.text_primary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&driver.display_name, 34))
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(&driver.start_type)
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&driver.file_name, 28))
                                            .monospace()
                                            .size(12.0),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&driver.image_path, 56))
                                            .size(11.0)
                                            .color(c(p.text_tertiary)),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                }
            });
    }

    pub(crate) fn ui_windows_health(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.refresh_events_snapshot();
        }
        let specs = self.specs.clone();
        let latest = self.latest.clone();
        let events = self.events.clone();
        let kb = self.event_kb.clone();
        let security = self.security.clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Windows Health");
                let uptime = format_span(std::time::Duration::from_secs(specs.uptime_seconds));
                let reboot_pending = latest.as_ref().map(|m| m.reboot_pending);
                let defender_running = latest.as_ref().map(|m| m.defender_running);
                let failed_services = latest
                    .as_ref()
                    .map(|m| m.services_failed_count)
                    .unwrap_or(0);
                let critical_errors = events
                    .records
                    .iter()
                    .filter(|r| matches!(r.level.as_str(), "Critical" | "Error"))
                    .count();
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Uptime",
                        &uptime,
                        &specs.os.version_string(),
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Restart pending",
                        &flag_text(reboot_pending, "Yes", "No"),
                        "updates waiting to apply",
                        match reboot_pending {
                            Some(true) => p.warning,
                            Some(false) => p.success,
                            None => p.text_tertiary,
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Defender",
                        &flag_text(defender_running, "Running", "Not running"),
                        &format!(
                            "CPU {:.1}%",
                            latest.as_ref().map(|m| m.defender_cpu_percent).unwrap_or(0.0)
                        ),
                        flag_color(p, defender_running),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Failed services",
                        &failed_services.to_string(),
                        "automatic-start services",
                        if failed_services > 0 {
                            p.warning
                        } else {
                            p.success
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Critical/error events",
                        &critical_errors.to_string(),
                        &format!("last {}h", events.lookback_hours),
                        if critical_errors > 0 {
                            p.warning
                        } else {
                            p.success
                        },
                        None,
                    );
                });
                ui.add_space(10.0);
                let wuauserv = latest.as_ref().and_then(|m| {
                    m.services
                        .iter()
                        .find(|s| s.service_name.eq_ignore_ascii_case("wuauserv"))
                        .map(|s| format!("{} ({})", s.state, s.start_type))
                });
                let failed_names = latest
                    .as_ref()
                    .map(|m| {
                        m.services
                            .iter()
                            .filter(|s| s.failed_to_start)
                            .map(|s| s.service_name.clone())
                            .take(8)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                let dirty_summary = match latest.as_ref() {
                    Some(m) => match m.any_dirty {
                        Some(true) => format!("Dirty: {}", m.dirty_label),
                        Some(false) => "Clean".to_string(),
                        None => "Unknown (dirty-bit query unavailable)".to_string(),
                    },
                    None => "Collecting live metrics...".to_string(),
                };
                let firewall = [
                    ("Domain", security.firewall_domain_enabled),
                    ("Private", security.firewall_private_enabled),
                    ("Public", security.firewall_public_enabled),
                ]
                .iter()
                .map(|(name, v)| format!("{name}: {}", flag_text(*v, "on", "off")))
                .collect::<Vec<_>>()
                .join(" · ");
                kv_card(
                    ui,
                    p,
                    "windows_health_grid",
                    &[
                        ("OS", specs.os.version_string()),
                        ("Edition", specs.os.edition_id.clone()),
                        ("Uptime", uptime),
                        (
                            "Windows Update (wuauserv)",
                            wuauserv.unwrap_or_else(|| "Service not found".to_string()),
                        ),
                        ("Dirty volumes", dirty_summary),
                        (
                            "Failed services",
                            if failed_names.is_empty() {
                                "None".to_string()
                            } else {
                                failed_names
                            },
                        ),
                        ("Firewall profiles", firewall),
                        (
                            "Secure Boot",
                            flag_text(security.secure_boot_enabled, "Enabled", "Disabled"),
                        ),
                    ],
                );
                ui.add_space(10.0);
                heading(ui, p, "Recent critical/error events");
                if !events.errors.is_empty() {
                    for err in &events.errors {
                        ui.label(
                            RichText::new(format!("Event log query problem: {err}"))
                                .size(12.0)
                                .color(c(p.warning)),
                        );
                    }
                }
                let recent: Vec<_> = events
                    .records
                    .iter()
                    .filter(|r| matches!(r.level.as_str(), "Critical" | "Error"))
                    .take(12)
                    .collect();
                if recent.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "No critical or error events in the last {}h.",
                            events.lookback_hours
                        ))
                        .color(c(p.success)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("windows_health_events_grid")
                            .spacing([14.0, 4.0])
                            .show(ui, |ui| {
                                for h in ["Time (UTC)", "Level", "Provider", "ID", "Meaning"] {
                                    ui.label(
                                        RichText::new(h)
                                            .strong()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.end_row();
                                for record in recent {
                                    let time = record
                                        .time_created
                                        .map(|t| t.format("%m-%d %H:%M").to_string())
                                        .unwrap_or_else(|| "-".to_string());
                                    let level_color = if record.level == "Critical" {
                                        p.danger
                                    } else {
                                        p.warning
                                    };
                                    ui.label(
                                        RichText::new(time)
                                            .monospace()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(&record.level)
                                            .size(12.0)
                                            .color(c(level_color)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&record.provider, 28))
                                            .size(12.0)
                                            .color(c(p.text_primary)),
                                    );
                                    ui.label(
                                        RichText::new(record.event_id.to_string())
                                            .monospace()
                                            .size(12.0),
                                    );
                                    ui.label(
                                        RichText::new(shorten(
                                            &recent_event_meaning(&kb, record),
                                            72,
                                        ))
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                }
            });
    }

    pub(crate) fn ui_troubleshoot(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.refresh_events_snapshot();
        }
        let latest = self.latest.clone();
        let volumes = latest
            .as_ref()
            .map(|m| m.volumes.clone())
            .unwrap_or_else(|| self.specs.volumes.clone());
        let events = self.events.clone();
        let history_len = self.history.cpu.len();
        let cpu_streak = self.history.cpu_streak_above(90.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Troubleshoot");
                self.ui_health_card(ui, p);
                ui.add_space(12.0);
                heading(ui, p, "Live diagnostics checklist");

                let full: Vec<String> = volumes
                    .iter()
                    .filter(|v| v.percent_used >= 90.0)
                    .map(|v| format!("{} {:.1}% used", v.primary, v.percent_used))
                    .collect();
                if volumes.is_empty() {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "Disk space",
                        "No volume data available.",
                    );
                } else if full.is_empty() {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "Disk space",
                        "No volume is 90% full or more.",
                    );
                } else {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Bad,
                        "Disk space",
                        &full.join("; "),
                    );
                }

                let dirty: Vec<String> = volumes
                    .iter()
                    .filter(|v| v.dirty == Some(true))
                    .map(|v| v.primary.clone())
                    .collect();
                let dirty_unknown = volumes.iter().any(|v| !v.is_removable && v.dirty.is_none());
                if !dirty.is_empty() {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Bad,
                        "Volume dirty bit",
                        &format!("{} set the dirty bit; run chkdsk.", dirty.join(", ")),
                    );
                } else if dirty_unknown || latest.as_ref().and_then(|m| m.any_dirty).is_none() && !volumes.is_empty() {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "Volume dirty bit",
                        "The dirty-bit query could not run on at least one fixed volume (needs elevation/non-removable NTFS).",
                    );
                } else {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "Volume dirty bit",
                        "No dirty volume reported.",
                    );
                }

                match latest.as_ref() {
                    Some(m) => {
                        if m.reboot_pending {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Warn,
                                "Restart pending",
                                "A Windows update is waiting for a restart to finish applying.",
                            );
                        } else {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Good,
                                "Restart pending",
                                "No restart is pending.",
                            );
                        }
                        if m.services_failed_count > 0 {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Bad,
                                "Failed services",
                                &format!(
                                    "{} automatic-start service(s) failed to start; see the Services tab.",
                                    m.services_failed_count
                                ),
                            );
                        } else if !m.services_available {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Unknown,
                                "Failed services",
                                "Service enumeration failed.",
                            );
                        } else {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Good,
                                "Failed services",
                                "No automatic-start service reported a failure.",
                            );
                        }
                        if m.defender_running {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Good,
                                "Microsoft Defender",
                                "MsMpEng is running.",
                            );
                        } else {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Bad,
                                "Microsoft Defender",
                                "The MsMpEng process was not found in the process list.",
                            );
                        }
                        if m.mem_available_percent < 10.0 || m.mem_percent >= 90.0 {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Warn,
                                "Memory pressure",
                                &format!(
                                    "{:.1}% RAM used ({} available).",
                                    m.mem_percent,
                                    format_bytes_measured(m.available_memory_bytes as f64)
                                ),
                            );
                        } else {
                            check_card(
                                ui,
                                p,
                                CheckStatus::Good,
                                "Memory pressure",
                                &format!(
                                    "{:.1}% RAM used, {:.1}% available.",
                                    m.mem_percent, m.mem_available_percent
                                ),
                            );
                        }
                    }
                    None => check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "Live checks",
                        "Waiting for the first live sample.",
                    ),
                }

                if history_len == 0 || (history_len as f32) < 20.0 {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "Sustained CPU",
                        &format!(
                            "Still collecting samples ({history_len} of 20 needed for a short window)."
                        ),
                    );
                } else if (cpu_streak as f32) * SAMPLE_INTERVAL_SECONDS >= SUSTAINED_CPU_SECONDS {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Warn,
                        "Sustained CPU",
                        &format!(
                            "CPU stayed above 90% for about {:.0}s; check top processes on Responsiveness.",
                            (cpu_streak as f32) * SAMPLE_INTERVAL_SECONDS
                        ),
                    );
                } else {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "Sustained CPU",
                        "No sustained CPU saturation above 90% in the recent history.",
                    );
                }

                let errors = events
                    .records
                    .iter()
                    .filter(|r| matches!(r.level.as_str(), "Critical" | "Error"))
                    .count();
                if !events.errors.is_empty() {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "Recent critical/error events",
                        &events.errors.join("; "),
                    );
                } else if errors > 0 {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Warn,
                        "Recent critical/error events",
                        &format!(
                            "{errors} critical/error event(s) in the last {}h; see the Events tab.",
                            events.lookback_hours
                        ),
                    );
                } else {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "Recent critical/error events",
                        &format!(
                            "No critical or error events in the last {}h.",
                            events.lookback_hours
                        ),
                    );
                }
            });
    }

    pub(crate) fn ui_responsiveness(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(m) = self.latest.clone() else {
            ui.centered_and_justified(|ui| {
                ui.spinner();
                ui.label("Collecting live metrics...");
            });
            return;
        };
        let cpu_points: Vec<f32> = self.history.cpu.iter().copied().collect();
        let ram_points: Vec<f32> = self.history.ram.iter().copied().collect();
        let streak = self.history.cpu_streak_above(90.0);
        let peak_cpu = self.history.peak_cpu();
        let peak_ram = self.history.peak_ram();
        let window_secs = cpu_points.len() as f32 * SAMPLE_INTERVAL_SECONDS;
        let top = filter_and_sort_processes(&m.processes, "", ProcessSort::Cpu);
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Responsiveness");
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "CPU now",
                        &format!("{:.1}%", m.cpu_percent),
                        &format!("peak {peak_cpu:.1}% in window"),
                        accent_for(p),
                        Some(&cpu_points),
                    );
                    tile(
                        ui,
                        p,
                        "Memory now",
                        &format!("{:.1}%", m.mem_percent),
                        &format!("peak {peak_ram:.1}% in window"),
                        Rgba::rgb(0xB1, 0x8C, 0xFF),
                        Some(&ram_points),
                    );
                    tile(
                        ui,
                        p,
                        "CPU > 90% streak",
                        &format!("{streak} samples"),
                        &format!("{:.1}s at {:.2}s/sample", streak as f32 * SAMPLE_INTERVAL_SECONDS, SAMPLE_INTERVAL_SECONDS),
                        if (streak as f32) * SAMPLE_INTERVAL_SECONDS >= SUSTAINED_CPU_SECONDS {
                            p.warning
                        } else {
                            p.success
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "History window",
                        &format!("{} samples", cpu_points.len()),
                        &format!("about {window_secs:.0}s captured"),
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                });
                ui.add_space(10.0);
                heading(ui, p, "Assessment");
                if (streak as f32) * SAMPLE_INTERVAL_SECONDS >= SUSTAINED_CPU_SECONDS {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Warn,
                        "CPU saturation",
                        &format!(
                            "CPU has been above 90% for about {:.0}s. Check the top processes below.",
                            (streak as f32) * SAMPLE_INTERVAL_SECONDS
                        ),
                    );
                } else if cpu_points.len() < 20 {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "CPU saturation",
                        "Still collecting enough samples to judge sustained load.",
                    );
                } else {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "CPU saturation",
                        "No sustained CPU saturation above 90% in the recent history window.",
                    );
                }
                if m.mem_available_percent < 10.0 || m.mem_percent >= 90.0 {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Warn,
                        "Memory pressure",
                        &format!(
                            "{:.1}% RAM used, only {:.1}% available.",
                            m.mem_percent, m.mem_available_percent
                        ),
                    );
                } else {
                    check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "Memory pressure",
                        &format!(
                            "{:.1}% RAM used, {:.1}% available.",
                            m.mem_percent, m.mem_available_percent
                        ),
                    );
                }
                match m.page_file_percent {
                    Some(v) if v >= 90.0 => check_card(
                        ui,
                        p,
                        CheckStatus::Warn,
                        "Page file",
                        &format!("{v:.1}% of the page file is in use."),
                    ),
                    Some(v) => check_card(
                        ui,
                        p,
                        CheckStatus::Good,
                        "Page file",
                        &format!("{v:.1}% of the page file is in use."),
                    ),
                    None => check_card(
                        ui,
                        p,
                        CheckStatus::Unknown,
                        "Page file",
                        "Page file usage could not be read.",
                    ),
                }
                check_card(
                    ui,
                    p,
                    CheckStatus::Unknown,
                    "Hard faults and disk busy",
                    &format!(
                        "Not collected in this build (hard faults: {}; disk busy: {}).",
                        m.hard_faults_per_sec
                            .map(|v| format!("{v:.1}/sec"))
                            .unwrap_or_else(|| "Unknown".to_string()),
                        m.disk_percent
                            .map(|v| format!("{v:.1}%"))
                            .unwrap_or_else(|| "Unknown".to_string())
                    ),
                );
                ui.add_space(10.0);
                kv_card(
                    ui,
                    p,
                    "responsiveness_details_grid",
                    &[
                        ("CPU now", format!("{:.1}%", m.cpu_percent)),
                        ("Peak CPU in window", format!("{peak_cpu:.1}%")),
                        ("Memory now", format!("{:.1}%", m.mem_percent)),
                        ("Peak memory in window", format!("{peak_ram:.1}%")),
                        (
                            "Available RAM",
                            format!(
                                "{} ({:.1}%)",
                                format_bytes_measured(m.available_memory_bytes as f64),
                                m.mem_available_percent
                            ),
                        ),
                        (
                            "Committed",
                            format!("{:.2} GB", m.committed_gb),
                        ),
                        (
                            "Page file",
                            m.page_file_percent
                                .map(|v| format!("{v:.1}%"))
                                .unwrap_or_else(|| "Unknown".to_string()),
                        ),
                        (
                            "Hard faults/sec",
                            m.hard_faults_per_sec
                                .map(|v| format!("{v:.1}"))
                                .unwrap_or_else(|| "Unknown".to_string()),
                        ),
                        (
                            "Disk busy",
                            m.disk_percent
                                .map(|v| format!("{v:.1}%"))
                                .unwrap_or_else(|| "Unknown".to_string()),
                        ),
                    ],
                );
                ui.add_space(10.0);
                heading(ui, p, "Top processes by CPU");
                table_card(ui, p, |ui| {
                    egui::Grid::new("responsiveness_top_processes")
                        .spacing([18.0, 4.0])
                        .show(ui, |ui| {
                            for h in ["PID", "Name", "CPU %", "Memory", "Status"] {
                                ui.label(
                                    RichText::new(h)
                                        .strong()
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                );
                            }
                            ui.end_row();
                            for r in top.iter().take(10) {
                                ui.label(RichText::new(r.pid.to_string()).monospace());
                                ui.label(
                                    RichText::new(shorten(&r.name, 34)).color(c(p.text_primary)),
                                );
                                ui.label(RichText::new(format!("{:.1}", r.cpu_percent)).monospace());
                                ui.label(
                                    RichText::new(format_bytes_measured(r.memory_bytes as f64))
                                        .monospace(),
                                );
                                ui.label(
                                    RichText::new(&r.status).color(c(p.text_secondary)),
                                );
                                ui.end_row();
                            }
                        });
                });
            });
    }

    pub(crate) fn ui_stability(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.refresh_events_snapshot();
        }
        let specs = self.specs.clone();
        let latest = self.latest.clone();
        let events = self.events.clone();
        let kb = self.event_kb.clone();
        let critical_errors = events
            .records
            .iter()
            .filter(|r| matches!(r.level.as_str(), "Critical" | "Error"))
            .count();
        let failed_services = latest
            .as_ref()
            .map(|m| m.services_failed_count)
            .unwrap_or(0);
        let boot_time = Utc
            .timestamp_opt(specs.boot_time_unix as i64, 0)
            .single()
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .unwrap_or_else(|| "Unknown".to_string());
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Stability");
                let uptime = format_span(std::time::Duration::from_secs(specs.uptime_seconds));
                let reboot_pending = latest.as_ref().map(|m| m.reboot_pending);
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Uptime",
                        &uptime,
                        &format!("booted {boot_time}"),
                        Rgba::rgb(0x3F, 0xA7, 0xFF),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Critical/error events",
                        &critical_errors.to_string(),
                        &format!("last {}h", events.lookback_hours),
                        if critical_errors > 0 {
                            p.warning
                        } else {
                            p.success
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Failed services",
                        &failed_services.to_string(),
                        "automatic-start services",
                        if failed_services > 0 {
                            p.warning
                        } else {
                            p.success
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Restart pending",
                        &flag_text(reboot_pending, "Yes", "No"),
                        "updates waiting to apply",
                        match reboot_pending {
                            Some(true) => p.warning,
                            Some(false) => p.success,
                            None => p.text_tertiary,
                        },
                        None,
                    );
                });
                ui.add_space(10.0);
                let dirty_summary = match latest.as_ref() {
                    Some(m) => match m.any_dirty {
                        Some(true) => format!("Dirty: {}", m.dirty_label),
                        Some(false) => "Clean".to_string(),
                        None => "Unknown".to_string(),
                    },
                    None => "Collecting live metrics...".to_string(),
                };
                kv_card(
                    ui,
                    p,
                    "stability_details_grid",
                    &[
                        ("OS", specs.os.version_string()),
                        ("Boot time", boot_time),
                        ("Uptime", uptime),
                        ("Dirty volumes", dirty_summary),
                        (
                            "Event query",
                            format!(
                                "System and Application logs, last {}h",
                                events.lookback_hours
                            ),
                        ),
                    ],
                );
                ui.add_space(10.0);
                heading(ui, p, "Recent critical and error events");
                if !events.errors.is_empty() {
                    for err in &events.errors {
                        ui.label(
                            RichText::new(format!("Event log query problem: {err}"))
                                .size(12.0)
                                .color(c(p.warning)),
                        );
                    }
                }
                let recent: Vec<_> = events
                    .records
                    .iter()
                    .filter(|r| matches!(r.level.as_str(), "Critical" | "Error"))
                    .take(25)
                    .collect();
                if recent.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "No critical or error events in the last {}h.",
                            events.lookback_hours
                        ))
                        .color(c(p.success)),
                    );
                } else {
                    table_card(ui, p, |ui| {
                        egui::Grid::new("stability_events_grid")
                            .spacing([14.0, 4.0])
                            .show(ui, |ui| {
                                for h in ["Time (UTC)", "Channel", "Provider", "ID", "Meaning"] {
                                    ui.label(
                                        RichText::new(h)
                                            .strong()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                }
                                ui.end_row();
                                for record in recent {
                                    let time = record
                                        .time_created
                                        .map(|t| t.format("%m-%d %H:%M").to_string())
                                        .unwrap_or_else(|| "-".to_string());
                                    ui.label(
                                        RichText::new(time)
                                            .monospace()
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(&record.channel)
                                            .size(12.0)
                                            .color(c(p.text_secondary)),
                                    );
                                    ui.label(
                                        RichText::new(shorten(&record.provider, 28))
                                            .size(12.0)
                                            .color(c(p.text_primary)),
                                    );
                                    ui.label(
                                        RichText::new(record.event_id.to_string())
                                            .monospace()
                                            .size(12.0),
                                    );
                                    ui.label(
                                        RichText::new(shorten(
                                            &recent_event_meaning(&kb, record),
                                            72,
                                        ))
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                }
            });
    }

    pub(crate) fn ui_events(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.refresh_events_snapshot();
        }
        let events = self.events.clone();
        let kb = self.event_kb.clone();
        let filtered = filter_event_records(&events.records, &self.event_filter, self.event_level);
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Events");
                ui.label(
                    RichText::new(format!(
                        "Event knowledge base: {} entries ({} overrides)",
                        kb.bundled_entry_count, kb.override_entry_count
                    ))
                    .size(12.0)
                    .color(c(p.text_secondary)),
                );
                if let Some(err) = &kb.overrides_load_error {
                    ui.label(
                        RichText::new(format!("event-kb-overrides.json failed to load: {err}"))
                            .size(12.0)
                            .color(c(p.warning)),
                    );
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Filter").color(c(p.text_secondary)));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.event_filter)
                            .desired_width(200.0)
                            .hint_text("provider, channel, summary or ID"),
                    );
                    ui.separator();
                    ui.label(RichText::new("Level").color(c(p.text_secondary)));
                    for level in EventLevelFilter::ALL {
                        let selected = self.event_level == level;
                        if ui
                            .selectable_label(
                                selected,
                                RichText::new(level.label()).color(if selected {
                                    c(accent_for(p))
                                } else {
                                    c(p.text_secondary)
                                }),
                            )
                            .clicked()
                        {
                            self.event_level = level;
                        }
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(format!(
                            "{} shown of {} (last {}h)",
                            filtered.len(),
                            events.records.len(),
                            events.lookback_hours
                        ))
                        .size(12.0)
                        .color(c(p.text_tertiary)),
                    );
                });
                if !events.errors.is_empty() {
                    for err in &events.errors {
                        ui.label(
                            RichText::new(format!("Event log query problem: {err}"))
                                .size(12.0)
                                .color(c(p.warning)),
                        );
                    }
                }
                ui.separator();
                if filtered.is_empty() {
                    ui.label(
                        RichText::new("No events match the current filter.")
                            .color(c(p.text_secondary)),
                    );
                    return;
                }
                table_card(ui, p, |ui| {
                    egui::Grid::new("events_table")
                        .spacing([14.0, 4.0])
                        .show(ui, |ui| {
                            for h in [
                                "Time (UTC)",
                                "Level",
                                "Channel",
                                "Provider",
                                "Event ID",
                                "Meaning",
                            ] {
                                ui.label(
                                    RichText::new(h)
                                        .strong()
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                );
                            }
                            ui.end_row();
                            for record in &filtered {
                                let time = record
                                    .time_created
                                    .map(|t| t.format("%m-%d %H:%M:%S").to_string())
                                    .unwrap_or_else(|| "-".to_string());
                                let level_color = match record.level.as_str() {
                                    "Critical" => p.danger,
                                    "Error" => p.danger,
                                    "Warning" => p.warning,
                                    _ => p.text_secondary,
                                };
                                ui.label(
                                    RichText::new(time)
                                        .monospace()
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                );
                                ui.label(
                                    RichText::new(&record.level)
                                        .size(12.0)
                                        .color(c(level_color)),
                                );
                                ui.label(
                                    RichText::new(&record.channel)
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                );
                                ui.label(
                                    RichText::new(shorten(&record.provider, 28))
                                        .size(12.0)
                                        .color(c(p.text_primary)),
                                );
                                ui.label(
                                    RichText::new(record.event_id.to_string())
                                        .monospace()
                                        .size(12.0),
                                );
                                let meaning = recent_event_meaning(&kb, record);
                                let hover = if let Some(entry) =
                                    kb.lookup(Some(&record.provider), record.event_id)
                                {
                                    let causes = if entry.likely_causes.is_empty() {
                                        "None listed".to_string()
                                    } else {
                                        entry.likely_causes.join("; ")
                                    };
                                    format!(
                                        "{}\nLikely causes: {}\nNext step: {}\nConfidence: {}",
                                        entry.meaning,
                                        causes,
                                        entry.next_step,
                                        entry.confidence.as_str()
                                    )
                                } else {
                                    format!(
                                        "No knowledge-base entry for {}|{}.\nEvent data: {}",
                                        record.provider,
                                        record.event_id,
                                        if record.summary.is_empty() {
                                            "-"
                                        } else {
                                            &record.summary
                                        }
                                    )
                                };
                                ui.label(
                                    RichText::new(shorten(&meaning, 64))
                                        .size(12.0)
                                        .color(c(p.text_secondary)),
                                )
                                .on_hover_text(hover);
                                ui.end_row();
                            }
                        });
                });
            });
    }

    pub(crate) fn ui_security(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.button("Refresh").clicked() {
            self.security = security::collect();
        }
        let sec = self.security.clone();
        let latest = self.latest.clone();
        let defender_running = latest.as_ref().map(|m| m.defender_running);
        let firewall_profiles = [
            sec.firewall_domain_enabled,
            sec.firewall_private_enabled,
            sec.firewall_public_enabled,
        ];
        let firewall_all_on = firewall_profiles.iter().all(|v| *v == Some(true));
        let firewall_any_off = firewall_profiles.contains(&Some(false));
        let firewall_value = if firewall_any_off {
            "Profile off"
        } else if firewall_all_on {
            "All on"
        } else {
            "Unknown"
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                heading(ui, p, "Security");
                ui.horizontal_wrapped(|ui| {
                    tile(
                        ui,
                        p,
                        "Defender process",
                        &flag_text(defender_running, "Running", "Not running"),
                        &format!(
                            "CPU {:.1}%",
                            latest.as_ref().map(|m| m.defender_cpu_percent).unwrap_or(0.0)
                        ),
                        flag_color(p, defender_running),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Real-time protection",
                        &flag_text(sec.defender_realtime_enabled, "Enabled", "Disabled"),
                        "Defender registry state",
                        flag_color(p, sec.defender_realtime_enabled),
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Firewall",
                        firewall_value,
                        "Domain / Private / Public",
                        if firewall_any_off {
                            p.danger
                        } else if firewall_all_on {
                            p.success
                        } else {
                            p.text_tertiary
                        },
                        None,
                    );
                    tile(
                        ui,
                        p,
                        "Secure Boot",
                        &flag_text(sec.secure_boot_enabled, "Enabled", "Disabled"),
                        "UEFI Secure Boot state",
                        flag_color(p, sec.secure_boot_enabled),
                        None,
                    );
                });
                ui.add_space(10.0);
                heading(ui, p, "Security posture");
                kv_card(
                    ui,
                    p,
                    "security_details_grid",
                    &[
                        (
                            "Defender process (MsMpEng)",
                            flag_text(defender_running, "Running", "Not running"),
                        ),
                        (
                            "Defender real-time protection",
                            flag_text(sec.defender_realtime_enabled, "Enabled", "Disabled"),
                        ),
                        (
                            "Firewall (Domain)",
                            flag_text(sec.firewall_domain_enabled, "Enabled", "Disabled"),
                        ),
                        (
                            "Firewall (Private)",
                            flag_text(sec.firewall_private_enabled, "Enabled", "Disabled"),
                        ),
                        (
                            "Firewall (Public)",
                            flag_text(sec.firewall_public_enabled, "Enabled", "Disabled"),
                        ),
                        (
                            "User Account Control",
                            flag_text(sec.uac_enabled, "Enabled", "Disabled"),
                        ),
                        (
                            "Secure Boot",
                            flag_text(sec.secure_boot_enabled, "Enabled", "Disabled"),
                        ),
                        (
                            "Other antivirus products",
                            "Unknown (SecurityCenter2/WMI is not queried)".to_string(),
                        ),
                    ],
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Values that are absent or blocked in the registry show as Unknown; the multiple-AV health rule stays under Could not check.",
                    )
                    .size(12.0)
                    .color(c(p.text_tertiary)),
                );
            });
    }
}
