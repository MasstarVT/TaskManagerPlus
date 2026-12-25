//! Builds the rules engine's metric bag from a live sample, mirroring
//! RulesEngineService.BuildMetricBag, including the unavailable-metrics set so a collector
//! failure reads as "couldn't check" rather than "checked and clean".

use crate::sampler::LiveMetrics;
use std::collections::HashSet;
use tmp_core::rules::MetricBag;

/// Matches RulesEngineService.SanitizeMetricKey: lowercase letters/digits kept, everything
/// else becomes '_', leading/trailing underscores trimmed.
pub fn sanitize_metric_key(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    let mapped: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    mapped.trim_matches('_').to_string()
}

/// Returns the metric bag plus the set of keys a collector could not populate this pass.
pub fn build_metric_bag(metrics: &LiveMetrics) -> (MetricBag, HashSet<String>) {
    let mut bag = MetricBag::new();
    let mut unavailable: HashSet<String> = HashSet::new();

    bag.insert("cpu.percent", metrics.cpu_percent);
    bag.insert("cpu.clockGhz", metrics.cpu_clock_ghz);
    bag.insert("mem.percent", metrics.mem_percent);
    bag.insert("mem.availablePercent", metrics.mem_available_percent);
    bag.insert("mem.committedGb", metrics.committed_gb);
    match metrics.page_file_percent {
        Some(v) => bag.insert("mem.pageFilePercent", v),
        None => {
            unavailable.insert("mem.pageFilePercent".to_string());
        }
    }
    match metrics.hard_faults_per_sec {
        Some(v) => bag.insert("mem.hardFaultsPerSec", v),
        None => {
            unavailable.insert("mem.hardFaultsPerSec".to_string());
        }
    }
    match metrics.disk_percent {
        Some(v) => bag.insert("disk.percent", v),
        None => {
            unavailable.insert("disk.percent".to_string());
        }
    }
    bag.insert("network.receiveBps", metrics.network_receive_bps);
    bag.insert("network.sendBps", metrics.network_send_bps);
    match metrics.network_has_errors {
        Some(v) => bag.insert("network.hasErrors", v),
        None => {
            unavailable.insert("network.hasErrors".to_string());
        }
    }

    if metrics.services_available {
        bag.insert("services.failedCount", metrics.services_failed_count as f64);
    } else {
        unavailable.insert("services.failedCount".to_string());
    }

    // No thermal sensor backend in this port: sensors are absent, so these keys are marked
    // unavailable (rules referencing them show "couldn't check", never a fabricated clean).
    unavailable.insert("thermal.cpuPackageC".to_string());
    unavailable.insert("thermal.deadFanDetected".to_string());

    bag.insert("system.rebootPending", metrics.reboot_pending);
    unavailable.insert("system.outdatedDriverCount".to_string());
    unavailable.insert("system.multipleAvActive".to_string());

    // Per-drive keys plus aggregate worst-volume keys.
    let mut max_percent_used = 0.0f64;
    let mut max_label = String::new();
    for volume in &metrics.volumes {
        let key = sanitize_metric_key(&volume.primary);
        if !key.is_empty() {
            bag.insert(&format!("disk.{key}.percentUsed"), volume.percent_used);
            if let Some(dirty) = volume.dirty {
                bag.insert(&format!("disk.{key}.isDirty"), dirty);
            }
        }
        if volume.percent_used > max_percent_used {
            max_percent_used = volume.percent_used;
            max_label = volume.primary.clone();
        }
    }
    bag.insert("disk.maxPercentUsed", max_percent_used);
    bag.insert("disk.maxPercentUsedLabel", max_label);
    match metrics.any_dirty {
        Some(v) => {
            bag.insert("disk.anyDirty", v);
            bag.insert("disk.dirtyLabel", metrics.dirty_label.clone());
        }
        None => {
            unavailable.insert("disk.anyDirty".to_string());
            unavailable.insert("disk.dirtyLabel".to_string());
        }
    }

    // Drive health (SMART/NVMe) is not collected in this port - mark unavailable.
    unavailable.insert("disk.anyHealthWarning".to_string());
    unavailable.insert("disk.healthWarningLabel".to_string());
    unavailable.insert("disk.healthWarningText".to_string());

    bag.insert("process.defenderCpuPercent", metrics.defender_cpu_percent);
    bag.insert("process.defenderRunning", metrics.defender_running);

    (bag, unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::VolumeInfo;

    fn sample_metrics() -> LiveMetrics {
        LiveMetrics {
            sampled_at: chrono::Utc::now(),
            cpu_percent: 42.0,
            cpu_per_core_percent: vec![42.0],
            cpu_clock_ghz: 3.5,
            mem_percent: 55.0,
            mem_available_percent: 45.0,
            total_memory_bytes: 16 << 30,
            used_memory_bytes: 9 << 30,
            available_memory_bytes: 7 << 30,
            page_file_percent: Some(25.0),
            hard_faults_per_sec: None,
            committed_gb: 10.0,
            disk_percent: None,
            volumes: vec![
                VolumeInfo {
                    primary: "C:".into(),
                    mount_point: "C:\\".into(),
                    file_system: "NTFS".into(),
                    total_bytes: 100,
                    available_bytes: 5,
                    percent_used: 95.0,
                    is_removable: false,
                    dirty: Some(false),
                },
                VolumeInfo {
                    primary: "D:".into(),
                    mount_point: "D:\\".into(),
                    file_system: "NTFS".into(),
                    total_bytes: 100,
                    available_bytes: 50,
                    percent_used: 50.0,
                    is_removable: false,
                    dirty: Some(true),
                },
            ],
            any_dirty: Some(true),
            dirty_label: "D:".into(),
            network_receive_bps: 1234.0,
            network_send_bps: 567.0,
            network_interfaces: vec![],
            network_has_errors: Some(false),
            services_failed_count: 2,
            services_available: true,
            services: vec![],
            processes: vec![],
            defender_running: true,
            defender_cpu_percent: 1.5,
            reboot_pending: true,
            cpu_rated_mhz: 3500,
        }
    }

    #[test]
    fn sanitize_metric_key_matches_rules_engine() {
        assert_eq!(sanitize_metric_key("C:"), "c");
        assert_eq!(sanitize_metric_key(" Mount (X:) "), "mount__x");
        assert_eq!(sanitize_metric_key("\\\\?\\Volume{abc}\\"), "volume_abc");
        assert_eq!(sanitize_metric_key(""), "");
        assert_eq!(sanitize_metric_key("   "), "");
        assert_eq!(sanitize_metric_key("A/B-C.D"), "a_b_c_d");
    }

    #[test]
    fn bag_carries_live_values_and_per_drive_keys() {
        let (bag, unavailable) = build_metric_bag(&sample_metrics());
        assert_eq!(bag.get("cpu.percent"), Some(&serde_json::json!(42.0)));
        assert_eq!(bag.get("mem.availablePercent"), Some(&serde_json::json!(45.0)));
        assert_eq!(bag.get("disk.c.percentUsed"), Some(&serde_json::json!(95.0)));
        assert_eq!(bag.get("disk.d.isDirty"), Some(&serde_json::json!(true)));
        assert_eq!(bag.get("disk.maxPercentUsed"), Some(&serde_json::json!(95.0)));
        assert_eq!(bag.get("disk.maxPercentUsedLabel"), Some(&serde_json::json!("C:")));
        assert_eq!(bag.get("disk.anyDirty"), Some(&serde_json::json!(true)));
        assert_eq!(bag.get("disk.dirtyLabel"), Some(&serde_json::json!("D:")));
        assert_eq!(bag.get("services.failedCount"), Some(&serde_json::json!(2.0)));
        assert_eq!(bag.get("system.rebootPending"), Some(&serde_json::json!(true)));
        assert_eq!(bag.get("process.defenderRunning"), Some(&serde_json::json!(true)));
        assert_eq!(bag.get("network.hasErrors"), Some(&serde_json::json!(false)));

        // Unavailable collectors are flagged, not fabricated.
        for key in [
            "thermal.cpuPackageC",
            "thermal.deadFanDetected",
            "system.outdatedDriverCount",
            "system.multipleAvActive",
            "disk.anyHealthWarning",
            "disk.healthWarningLabel",
            "disk.healthWarningText",
            "mem.hardFaultsPerSec",
            "disk.percent",
        ] {
            assert!(unavailable.contains(key), "expected {key} unavailable");
            assert!(bag.get(key).is_none(), "{key} should not be in the bag");
        }
        assert!(!unavailable.contains("cpu.percent"));
        assert!(!unavailable.contains("disk.anyDirty"));
    }

    #[test]
    fn unknown_collectors_mark_keys_unavailable() {
        let mut m = sample_metrics();
        m.page_file_percent = None;
        m.network_has_errors = None;
        m.services_available = false;
        m.any_dirty = None;
        m.volumes[0].dirty = None;
        m.volumes[1].dirty = None;
        let (bag, unavailable) = build_metric_bag(&m);
        for key in [
            "mem.pageFilePercent",
            "network.hasErrors",
            "services.failedCount",
            "disk.anyDirty",
            "disk.dirtyLabel",
        ] {
            assert!(unavailable.contains(key));
            assert!(bag.get(key).is_none());
        }
        // Per-volume percentUsed stays, isDirty is absent when unknown.
        assert!(bag.get("disk.c.percentUsed").is_some());
        assert!(bag.get("disk.c.isDirty").is_none());
    }

    #[test]
    fn no_dirty_volume_clears_label() {
        let mut m = sample_metrics();
        m.any_dirty = Some(false);
        m.dirty_label = String::new();
        m.volumes[1].dirty = Some(false);
        let (bag, _) = build_metric_bag(&m);
        assert_eq!(bag.get("disk.anyDirty"), Some(&serde_json::json!(false)));
        assert_eq!(bag.get("disk.dirtyLabel"), Some(&serde_json::json!("")));
    }
}
