//! Live system sampler feeding the Summary/CPU/Memory/Storage/Network health metrics.

use crate::processes::{self, ProcessRow};
use crate::services::{self, ServiceRow};
use crate::system::{self, VolumeInfo};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::collections::HashMap;
use std::time::Instant;
use sysinfo::{Disks, Networks, System};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NetworkInterfaceInfo {
    pub name: String,
    pub mac_address: String,
    pub receive_bps: f64,
    pub send_bps: f64,
    pub total_received_bytes: u64,
    pub total_transmitted_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveMetrics {
    pub sampled_at: DateTime<Utc>,
    pub cpu_percent: f64,
    /// Usage percent for each logical CPU, in core order.
    pub cpu_per_core_percent: Vec<f64>,
    pub cpu_clock_ghz: f64,
    pub mem_percent: f64,
    pub mem_available_percent: f64,
    pub total_memory_bytes: u64,
    pub used_memory_bytes: u64,
    pub available_memory_bytes: u64,
    /// Swap/pagefile usage percent, None when there is no pagefile / it can't be read.
    pub page_file_percent: Option<f64>,
    /// Hard page faults/sec (not available without PDH counters) - always None (unknown).
    pub hard_faults_per_sec: Option<f64>,
    pub committed_gb: f64,
    /// Disk busy percent (requires PDH counters) - always None (unknown).
    pub disk_percent: Option<f64>,
    pub volumes: Vec<VolumeInfo>,
    /// Aggregate dirty-bit state across fixed volumes; None when unknown for at least one and
    /// none reported dirty.
    pub any_dirty: Option<bool>,
    pub dirty_label: String,
    pub network_receive_bps: f64,
    pub network_send_bps: f64,
    /// Per-interface rates and totals from sysinfo's network table.
    pub network_interfaces: Vec<NetworkInterfaceInfo>,
    /// Network adapter error state (not exposed by sysinfo) - always None (unknown).
    pub network_has_errors: Option<bool>,
    pub services_failed_count: usize,
    pub services_available: bool,
    pub services: Vec<ServiceRow>,
    pub processes: Vec<ProcessRow>,
    pub defender_running: bool,
    pub defender_cpu_percent: f64,
    pub reboot_pending: bool,
    pub cpu_rated_mhz: u32,
}

fn net_totals(networks: &Networks) -> (u64, u64) {
    let mut rx = 0u64;
    let mut tx = 0u64;
    for data in networks.values() {
        rx = rx.saturating_add(data.received());
        tx = tx.saturating_add(data.transmitted());
    }
    (rx, tx)
}

pub struct Sampler {
    system: System,
    networks: Networks,
    disks: Disks,
    prev_rx: u64,
    prev_tx: u64,
    prev_interfaces: HashMap<String, (u64, u64)>,
    prev_instant: Instant,
    cpu_rated_mhz: u32,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        let mut system = System::new_all();
        system.refresh_cpu_usage();
        system.refresh_memory();
        processes::refresh_processes(&mut system);
        let networks = Networks::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        let (prev_rx, prev_tx) = net_totals(&networks);
        let prev_interfaces = networks
            .iter()
            .map(|(name, data)| {
                (
                    name.clone(),
                    (data.total_received(), data.total_transmitted()),
                )
            })
            .collect();
        let cpu_rated_mhz = system::reg_u32(
            "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
            "~MHz",
        )
        .unwrap_or(0);
        Self {
            system,
            networks,
            disks,
            prev_rx,
            prev_tx,
            prev_interfaces,
            prev_instant: Instant::now(),
            cpu_rated_mhz,
        }
    }

    /// Takes one sample. Blocks only long enough to satisfy sysinfo's minimum CPU measurement
    /// interval (200 ms) since the previous tick so the first reading is meaningful.
    pub fn sample(&mut self) -> LiveMetrics {
        let min_interval = sysinfo::MINIMUM_CPU_UPDATE_INTERVAL;
        let elapsed = self.prev_instant.elapsed();
        if elapsed < min_interval {
            std::thread::sleep(min_interval - elapsed);
        }

        self.system.refresh_cpu_usage();
        self.system.refresh_memory();
        processes::refresh_processes(&mut self.system);
        self.networks.refresh();
        self.disks.refresh();

        let now_instant = Instant::now();
        let elapsed_secs = now_instant
            .duration_since(self.prev_instant)
            .as_secs_f64()
            .max(0.001);
        let (rx, tx) = net_totals(&self.networks);
        let receive_bps = rx.saturating_sub(self.prev_rx) as f64 / elapsed_secs;
        let send_bps = tx.saturating_sub(self.prev_tx) as f64 / elapsed_secs;
        self.prev_rx = rx;
        self.prev_tx = tx;

        let mut network_interfaces = Vec::new();
        let mut next_interfaces = HashMap::new();
        for (name, data) in self.networks.iter() {
            let total_rx = data.total_received();
            let total_tx = data.total_transmitted();
            let (prev_interface_rx, prev_interface_tx) = self
                .prev_interfaces
                .get(name)
                .copied()
                .unwrap_or((total_rx, total_tx));
            let mac = data.mac_address();
            let mac_address = if mac.is_unspecified() {
                "Unknown".to_string()
            } else {
                mac.to_string()
            };
            network_interfaces.push(NetworkInterfaceInfo {
                name: name.clone(),
                mac_address,
                receive_bps: total_rx.saturating_sub(prev_interface_rx) as f64 / elapsed_secs,
                send_bps: total_tx.saturating_sub(prev_interface_tx) as f64 / elapsed_secs,
                total_received_bytes: total_rx,
                total_transmitted_bytes: total_tx,
            });
            next_interfaces.insert(name.clone(), (total_rx, total_tx));
        }
        network_interfaces.sort_by(|a, b| a.name.cmp(&b.name));
        self.prev_interfaces = next_interfaces;
        self.prev_instant = now_instant;

        let cpu_percent = (self.system.global_cpu_info().cpu_usage() as f64).clamp(0.0, 100.0);
        let cpu_per_core_percent: Vec<f64> = self
            .system
            .cpus()
            .iter()
            .map(|cpu| (cpu.cpu_usage() as f64).clamp(0.0, 100.0))
            .collect();
        let total_memory = self.system.total_memory();
        let used_memory = self.system.used_memory();
        let available_memory = self.system.available_memory();
        let mem_percent = if total_memory > 0 {
            used_memory as f64 * 100.0 / total_memory as f64
        } else {
            0.0
        };
        let mem_available_percent = if total_memory > 0 {
            available_memory as f64 * 100.0 / total_memory as f64
        } else {
            0.0
        };

        let total_swap = self.system.total_swap();
        let used_swap = self.system.used_swap();
        let page_file_percent = if total_swap > 0 {
            Some(used_swap as f64 * 100.0 / total_swap as f64)
        } else {
            None
        };
        let committed_gb = (used_memory.saturating_add(used_swap)) as f64 / 1_073_741_824.0;

        let cpu_clock_ghz = self
            .system
            .cpus()
            .first()
            .map(|c| c.frequency() as f64 / 1000.0)
            .filter(|f| *f > 0.0)
            .unwrap_or(self.cpu_rated_mhz as f64 / 1000.0);

        let volumes = system::volumes_from_disks(&self.disks);
        let mut any_dirty: Option<bool> = Some(false);
        let mut dirty_label = String::new();
        for v in &volumes {
            match v.dirty {
                Some(true) => {
                    any_dirty = Some(true);
                    if dirty_label.is_empty() {
                        dirty_label = v.primary.clone();
                    }
                }
                Some(false) => {}
                None => {
                    if !v.is_removable && any_dirty == Some(false) {
                        any_dirty = None;
                    }
                }
            }
        }
        if any_dirty != Some(true) {
            dirty_label.clear();
        }

        let processes = processes::list_processes(&self.system);
        let defender_running = processes::has_process_named(&processes, "MsMpEng");
        let defender_cpu_percent = processes::cpu_percent_of(&processes, "MsMpEng");

        let (services, services_failed_count, services_available) =
            match services::list_services() {
                Ok(rows) => {
                    let failed = services::failed_count(&rows);
                    (rows, failed, true)
                }
                Err(_) => (Vec::new(), 0, false),
            };

        LiveMetrics {
            sampled_at: Utc::now(),
            cpu_percent,
            cpu_per_core_percent,
            cpu_clock_ghz,
            mem_percent,
            mem_available_percent,
            total_memory_bytes: total_memory,
            used_memory_bytes: used_memory,
            available_memory_bytes: available_memory,
            page_file_percent,
            hard_faults_per_sec: None,
            committed_gb,
            disk_percent: None,
            volumes,
            any_dirty,
            dirty_label,
            network_receive_bps: receive_bps,
            network_send_bps: send_bps,
            network_interfaces,
            network_has_errors: None,
            services_failed_count,
            services_available,
            services,
            processes,
            defender_running,
            defender_cpu_percent,
            reboot_pending: system::reboot_pending(),
            cpu_rated_mhz: self.cpu_rated_mhz,
        }
    }
}

pub fn format_summary_text(m: &LiveMetrics) -> String {
    use tmp_core::formatting::{format_byte_rate, format_bytes_measured};
    let mut out = String::new();
    out.push_str(&format!("CPU:      {:.1}% at {:.2} GHz\n", m.cpu_percent, m.cpu_clock_ghz));
    out.push_str(&format!(
        "Memory:   {:.1}% used ({} of {}, {} available, {:.1}% free)\n",
        m.mem_percent,
        format_bytes_measured(m.used_memory_bytes as f64),
        format_bytes_measured(m.total_memory_bytes as f64),
        format_bytes_measured(m.available_memory_bytes as f64),
        m.mem_available_percent
    ));
    match m.page_file_percent {
        Some(p) => out.push_str(&format!("Pagefile: {:.1}% used\n", p)),
        None => out.push_str("Pagefile: Unknown\n"),
    }
    out.push_str(&format!("Committed:{:.2} GB\n", m.committed_gb));
    out.push_str(&format!(
        "Network:  {} down, {} up\n",
        format_byte_rate(m.network_receive_bps),
        format_byte_rate(m.network_send_bps)
    ));
    out.push_str(&format!(
        "Services: {} failed to start\n",
        m.services_failed_count
    ));
    out.push_str(&format!("Processes:{} running\n", m.processes.len()));
    out.push_str(&format!(
        "Restart:  {}\n",
        if m.reboot_pending { "pending" } else { "not pending" }
    ));
    out.push_str(&format!(
        "Defender: {}\n",
        if m.defender_running { "running" } else { "not running" }
    ));
    for v in &m.volumes {
        out.push_str(&format!(
            "Volume {} {:.1}% used, {} free\n",
            v.primary,
            v.percent_used,
            format_bytes_measured(v.available_bytes as f64)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_produces_plausible_live_values() {
        let mut sampler = Sampler::new();
        let m = sampler.sample();
        assert!(m.cpu_percent >= 0.0 && m.cpu_percent <= 100.0);
        assert!(!m.cpu_per_core_percent.is_empty());
        assert!(m.cpu_per_core_percent.iter().all(|v| (0.0..=100.0).contains(v)));
        assert!(m.cpu_clock_ghz > 0.0);
        assert!(m.total_memory_bytes > 0);
        assert!(m.mem_percent > 0.0 && m.mem_percent <= 100.0);
        assert!(m.mem_available_percent >= 0.0 && m.mem_available_percent <= 100.0);
        assert!(m.mem_percent + m.mem_available_percent <= 101.0);
        assert!(m.committed_gb > 0.0);
        assert!(m.network_receive_bps >= 0.0);
        assert!(m.network_send_bps >= 0.0);
        assert!(!m.processes.is_empty());
        assert!(m.processes.iter().any(|p| p.pid == std::process::id()));
        assert!(m.services_available, "service enumeration should succeed");
        assert!(!m.services.is_empty());
        assert_eq!(
            m.services_failed_count,
            m.services.iter().filter(|s| s.failed_to_start).count()
        );
        assert!(!m.volumes.is_empty());
        // Honest unknowns stay unknown rather than fabricated zeros.
        assert_eq!(m.hard_faults_per_sec, None);
        assert_eq!(m.disk_percent, None);
        assert_eq!(m.network_has_errors, None);
        if m.any_dirty == Some(true) {
            assert!(!m.dirty_label.is_empty());
        } else {
            assert!(m.dirty_label.is_empty());
        }
    }

    #[test]
    fn second_sample_has_non_negative_network_rates() {
        let mut sampler = Sampler::new();
        let _first = sampler.sample();
        let second = sampler.sample();
        assert!(second.network_receive_bps >= 0.0);
        assert!(second.network_send_bps >= 0.0);
        assert!(second.sampled_at >= _first.sampled_at);
        for iface in &second.network_interfaces {
            assert!(!iface.name.is_empty());
            assert!(!iface.mac_address.is_empty());
            assert!(iface.receive_bps >= 0.0);
            assert!(iface.send_bps >= 0.0);
        }
    }

    #[test]
    fn summary_text_contains_every_section() {
        let mut sampler = Sampler::new();
        let m = sampler.sample();
        let text = format_summary_text(&m);
        for needle in ["CPU:", "Memory:", "Pagefile:", "Committed:", "Network:", "Services:", "Processes:", "Restart:", "Defender:"] {
            assert!(text.contains(needle), "missing {needle} in:\n{text}");
        }
    }
}
