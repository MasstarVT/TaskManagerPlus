//! Pure, testable GUI state: navigation tree, theme preferences, process filtering and
//! rolling history buffers. Kept free of egui so it can be unit tested headlessly.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use tmp_core::theme::{resolve_palette, Palette, THEME_MODES};
use tmp_sys::events::EventRecord;
use tmp_sys::processes::{sort_processes, ProcessRow, ProcessSort};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabDef {
    pub group: &'static str,
    pub leaf: &'static str,
    /// True when this tab has a real view.
    pub implemented: bool,
}

pub struct GroupDef {
    pub name: &'static str,
    pub tabs: &'static [TabDef],
}

const SUMMARY_TABS: &[TabDef] = &[TabDef {
    group: "Summary",
    leaf: "Summary",
    implemented: true,
}];

const HARDWARE_TABS: &[TabDef] = &[
    TabDef { group: "Hardware", leaf: "CPU", implemented: true },
    TabDef { group: "Hardware", leaf: "Memory", implemented: true },
    TabDef { group: "Hardware", leaf: "Storage", implemented: true },
    TabDef { group: "Hardware", leaf: "Network", implemented: true },
    TabDef { group: "Hardware", leaf: "GPU", implemented: true },
    TabDef { group: "Hardware", leaf: "Energy & Thermals", implemented: true },
];

const ACTIVITY_TABS: &[TabDef] = &[
    TabDef { group: "Activity", leaf: "Processes", implemented: true },
    TabDef { group: "Activity", leaf: "Services", implemented: true },
    TabDef { group: "Activity", leaf: "Startup", implemented: true },
];

const SYSTEM_TABS: &[TabDef] = &[
    TabDef { group: "System", leaf: "System", implemented: true },
    TabDef { group: "System", leaf: "Devices & Drivers", implemented: true },
    TabDef { group: "System", leaf: "Windows Health", implemented: true },
];

const DIAGNOSTICS_TABS: &[TabDef] = &[
    TabDef { group: "Diagnostics", leaf: "Troubleshoot", implemented: true },
    TabDef { group: "Diagnostics", leaf: "Responsiveness", implemented: true },
    TabDef { group: "Diagnostics", leaf: "Stability", implemented: true },
    TabDef { group: "Diagnostics", leaf: "Events", implemented: true },
];

const SECURITY_TABS: &[TabDef] = &[TabDef {
    group: "Security",
    leaf: "Security",
    implemented: true,
}];

pub const GROUPS: &[GroupDef] = &[
    GroupDef { name: "Summary", tabs: SUMMARY_TABS },
    GroupDef { name: "Hardware", tabs: HARDWARE_TABS },
    GroupDef { name: "Activity", tabs: ACTIVITY_TABS },
    GroupDef { name: "System", tabs: SYSTEM_TABS },
    GroupDef { name: "Diagnostics", tabs: DIAGNOSTICS_TABS },
    GroupDef { name: "Security", tabs: SECURITY_TABS },
];

/// Every leaf tab in display order.
pub fn all_tabs() -> Vec<TabDef> {
    GROUPS.iter().flat_map(|g| g.tabs.iter().copied()).collect()
}

pub fn group(name: &str) -> Option<&'static GroupDef> {
    GROUPS.iter().find(|g| g.name == name)
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct NavState {
    pub tab_index: usize,
}

impl NavState {
    pub fn current(&self) -> TabDef {
        let tabs = all_tabs();
        tabs[self.tab_index.min(tabs.len() - 1)]
    }

    pub fn select_tab(&mut self, index: usize) {
        let count = all_tabs().len();
        if index < count {
            self.tab_index = index;
        }
    }

    /// Selecting a group's pill: keep the current leaf when it's already in that group,
    /// otherwise land on the group's first leaf.
    pub fn select_group(&mut self, group_name: &str) {
        if self.current().group == group_name {
            return;
        }
        let tabs = all_tabs();
        if let Some(idx) = tabs.iter().position(|t| t.group == group_name) {
            self.tab_index = idx;
        }
    }

    /// Selects a tab by its leaf header text.
    pub fn select_tab_by_name(&mut self, leaf: &str) -> bool {
        let tabs = all_tabs();
        if let Some(idx) = tabs.iter().position(|t| t.leaf.eq_ignore_ascii_case(leaf)) {
            self.tab_index = idx;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub mode: String,
    pub saturation: f64,
    pub color_blind_safe: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            mode: "Dark".to_string(),
            saturation: 1.0,
            color_blind_safe: false,
        }
    }
}

impl ThemeConfig {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<ThemeConfig>(&text).ok())
            .map(|mut cfg| {
                if !THEME_MODES.contains(&cfg.mode.as_str()) {
                    cfg.mode = "Dark".to_string();
                }
                if !(0.0..=2.0).contains(&cfg.saturation) {
                    cfg.saturation = 1.0;
                }
                cfg
            })
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    /// Resolves the palette, falling back to Dark if the stored mode is unknown.
    pub fn resolve(&self) -> Palette {
        resolve_palette(&self.mode, self.saturation, self.color_blind_safe)
            .or_else(|| resolve_palette("Dark", self.saturation, self.color_blind_safe))
            .expect("Dark palette always exists")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceStateFilter {
    All,
    Running,
    Stopped,
    Paused,
}

impl ServiceStateFilter {
    pub const ALL: [ServiceStateFilter; 4] = [
        Self::All,
        Self::Running,
        Self::Stopped,
        Self::Paused,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Running => "Running",
            Self::Stopped => "Stopped",
            Self::Paused => "Paused",
        }
    }

    pub fn matches(self, state: &str) -> bool {
        match self {
            Self::All => true,
            Self::Running => state.eq_ignore_ascii_case("Running"),
            Self::Stopped => state.eq_ignore_ascii_case("Stopped"),
            Self::Paused => state.eq_ignore_ascii_case("Paused"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventLevelFilter {
    All,
    Critical,
    Error,
    Warning,
}

impl EventLevelFilter {
    pub const ALL: [EventLevelFilter; 4] = [
        Self::All,
        Self::Critical,
        Self::Error,
        Self::Warning,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Critical => "Critical",
            Self::Error => "Error",
            Self::Warning => "Warning",
        }
    }

    pub fn matches(self, level: &str) -> bool {
        match self {
            Self::All => true,
            other => level.eq_ignore_ascii_case(other.label()),
        }
    }
}

/// Filters event records by level and a case-insensitive provider/channel/summary/ID match.
pub fn filter_event_records(
    records: &[EventRecord],
    filter: &str,
    level: EventLevelFilter,
) -> Vec<EventRecord> {
    let needle = filter.trim().to_ascii_lowercase();
    records
        .iter()
        .filter(|r| {
            level.matches(&r.level)
                && (needle.is_empty()
                    || r.provider.to_ascii_lowercase().contains(&needle)
                    || r.channel.to_ascii_lowercase().contains(&needle)
                    || r.summary.to_ascii_lowercase().contains(&needle)
                    || r.event_id.to_string().contains(&needle))
        })
        .cloned()
        .collect()
}

/// Filters process rows by a case-insensitive name/path substring and sorts them.
pub fn filter_and_sort_processes(
    rows: &[ProcessRow],
    filter: &str,
    sort: ProcessSort,
) -> Vec<ProcessRow> {
    let needle = filter.trim().to_ascii_lowercase();
    let mut out: Vec<ProcessRow> = rows
        .iter()
        .filter(|r| {
            needle.is_empty()
                || r.name.to_ascii_lowercase().contains(&needle)
                || r.exe
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
        })
        .cloned()
        .collect();
    sort_processes(&mut out, sort);
    out
}

pub const HISTORY_CAPACITY: usize = 60;

/// Rolling 60-sample history for the Summary sparklines and sustained-rule evaluation.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub cpu: VecDeque<f32>,
    pub ram: VecDeque<f32>,
}

impl History {
    pub fn push(&mut self, cpu: f32, ram: f32) {
        self.cpu.push_back(cpu.clamp(0.0, 100.0));
        self.ram.push_back(ram.clamp(0.0, 100.0));
        while self.cpu.len() > HISTORY_CAPACITY {
            self.cpu.pop_front();
        }
        while self.ram.len() > HISTORY_CAPACITY {
            self.ram.pop_front();
        }
    }

    pub fn cpu_f64(&self) -> Vec<f64> {
        self.cpu.iter().map(|v| *v as f64).collect()
    }

    pub fn ram_f64(&self) -> Vec<f64> {
        self.ram.iter().map(|v| *v as f64).collect()
    }

    /// Number of most-recent consecutive samples at or above `threshold`.
    pub fn cpu_streak_above(&self, threshold: f32) -> usize {
        self.cpu
            .iter()
            .rev()
            .take_while(|&&v| v >= threshold)
            .count()
    }

    pub fn peak_cpu(&self) -> f32 {
        self.cpu.iter().copied().fold(0.0, f32::max)
    }

    pub fn peak_ram(&self) -> f32 {
        self.ram.iter().copied().fold(0.0, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_tree_has_six_groups_and_eighteen_tabs() {
        let tabs = all_tabs();
        assert_eq!(GROUPS.len(), 6);
        assert_eq!(tabs.len(), 18);
        assert_eq!(GROUPS.iter().map(|g| g.name).collect::<Vec<_>>(), vec!["Summary", "Hardware", "Activity", "System", "Diagnostics", "Security"]);
        // Group sizes: 1, 6, 3, 3, 4, 1
        assert_eq!(GROUPS.iter().map(|g| g.tabs.len()).collect::<Vec<_>>(), vec![1, 6, 3, 3, 4, 1]);
        // Headers are unique so every tab is addressable by name.
        let mut leaves: Vec<&str> = tabs.iter().map(|t| t.leaf).collect();
        let count = leaves.len();
        leaves.sort_unstable();
        leaves.dedup();
        assert_eq!(leaves.len(), count);
        // Every leaf tab now has a real view.
        assert!(tabs.iter().all(|t| t.implemented));
    }

    #[test]
    fn navigation_by_group_and_by_name() {
        let mut nav = NavState::default();
        assert_eq!(nav.current().leaf, "Summary");
        nav.select_group("Hardware");
        assert_eq!(nav.current().leaf, "CPU");
        // Re-selecting the same group keeps the current leaf.
        nav.select_tab_by_name("Network");
        assert_eq!(nav.current().leaf, "Network");
        nav.select_group("Hardware");
        assert_eq!(nav.current().leaf, "Network");
        nav.select_group("Activity");
        assert_eq!(nav.current().leaf, "Processes");
        assert!(nav.select_tab_by_name("startup"));
        assert_eq!(nav.current().leaf, "Startup");
        assert_eq!(nav.current().group, "Activity");
        assert!(!nav.select_tab_by_name("System Specs"));
        assert!(nav.select_tab_by_name("System"));
        assert_eq!(nav.current().group, "System");
        assert!(group("Nope").is_none());
        nav.select_tab(5);
        assert_eq!(nav.tab_index, 5);
        // Out-of-range indices are ignored rather than panicking or clamping.
        nav.select_tab(999);
        assert_eq!(nav.tab_index, 5);
    }

    #[test]
    fn theme_config_roundtrips_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme-gui.json");
        let mut cfg = ThemeConfig::default();
        assert_eq!(cfg.resolve().bg.to_hex(), "#17171A");
        cfg.mode = "Light".into();
        cfg.saturation = 1.25;
        cfg.color_blind_safe = true;
        cfg.save(&path);
        let loaded = ThemeConfig::load(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.resolve().success.to_hex(), "#006CA8");

        // Corrupt or out-of-range files degrade to valid defaults.
        fs::write(&path, "{broken").unwrap();
        assert_eq!(ThemeConfig::load(&path), ThemeConfig::default());
        fs::write(&path, r#"{"mode":"Neon","saturation":9.0,"color_blind_safe":false}"#).unwrap();
        let fixed = ThemeConfig::load(&path);
        assert_eq!(fixed.mode, "Dark");
        assert_eq!(fixed.saturation, 1.0);
        assert!(ThemeConfig::load(&dir.path().join("missing.json")).mode == "Dark");
    }

    #[test]
    fn service_state_filters_match_states() {
        assert!(ServiceStateFilter::All.matches("Running"));
        assert!(ServiceStateFilter::Running.matches("running"));
        assert!(!ServiceStateFilter::Running.matches("Stopped"));
        assert!(ServiceStateFilter::Stopped.matches("Stopped"));
        assert!(ServiceStateFilter::Paused.matches("Paused"));
        assert!(!ServiceStateFilter::Paused.matches("Manual"));
    }

    #[test]
    fn process_filter_matches_name_and_path_and_sorts() {
        let mk = |pid: u32, name: &str, exe: Option<&str>, cpu: f64, mem: u64| ProcessRow {
            pid,
            name: name.into(),
            cpu_percent: cpu,
            memory_bytes: mem,
            virtual_memory_bytes: 0,
            parent_pid: None,
            exe: exe.map(str::to_string),
            status: "Running".into(),
            start_time: 0,
        };
        let rows = vec![
            mk(1, "chrome.exe", Some("C:\\Chrome\\chrome.exe"), 5.0, 100),
            mk(2, "Discord.exe", None, 30.0, 300),
            mk(3, "notepad.exe", Some("C:\\Windows\\notepad.exe"), 1.0, 200),
        ];
        let by_cpu = filter_and_sort_processes(&rows, "", ProcessSort::Cpu);
        assert_eq!(by_cpu.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![2, 1, 3]);
        let filtered = filter_and_sort_processes(&rows, "CHROME", ProcessSort::Name);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].pid, 1);
        // Path substring also matches.
        let by_path = filter_and_sort_processes(&rows, "windows\\", ProcessSort::Pid);
        assert_eq!(by_path.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![3]);
        assert!(filter_and_sort_processes(&rows, "zzz", ProcessSort::Cpu).is_empty());
    }

    #[test]
    fn history_caps_at_sixty_samples() {
        let mut h = History::default();
        for i in 0..75 {
            h.push(i as f32, 150.0);
        }
        assert_eq!(h.cpu.len(), HISTORY_CAPACITY);
        assert_eq!(h.ram.len(), HISTORY_CAPACITY);
        // Oldest samples dropped; the newest stored value is the last pushed one.
        assert_eq!(h.cpu.front().copied(), Some(15.0));
        assert_eq!(h.cpu.back().copied(), Some(74.0));
        assert_eq!(h.ram.back().copied(), Some(100.0));
        assert_eq!(h.cpu_f64().len(), 60);
        assert_eq!(*h.ram_f64().last().unwrap(), 100.0);
        // Values are clamped into 0..100.
        h.push(150.0, -5.0);
        assert_eq!(h.cpu.back().copied(), Some(100.0));
        assert_eq!(h.ram.back().copied(), Some(0.0));
        assert_eq!(h.cpu.len(), HISTORY_CAPACITY);
    }

    #[test]
    fn history_streak_and_peaks_use_recent_samples() {
        let mut h = History::default();
        h.push(95.0, 40.0);
        h.push(30.0, 70.0);
        h.push(91.0, 50.0);
        h.push(92.0, 60.0);
        assert_eq!(h.cpu_streak_above(90.0), 2);
        assert_eq!(h.cpu_streak_above(95.0), 0);
        assert_eq!(h.peak_cpu(), 95.0);
        assert_eq!(h.peak_ram(), 70.0);
    }

    #[test]
    fn event_filter_matches_level_and_text() {
        let mk = |provider: &str, event_id: i64, level: &str, summary: &str| EventRecord {
            channel: "System".into(),
            provider: provider.into(),
            event_id,
            level: level.into(),
            time_created: None,
            record_id: 0,
            summary: summary.into(),
        };
        let records = vec![
            mk("disk", 153, "Error", "controller error"),
            mk("Microsoft-Windows-Ntfs", 98, "Warning", "dirty bit"),
            mk("disk", 11, "Critical", "retry failed"),
        ];
        let errors = filter_event_records(&records, "", EventLevelFilter::Error);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].event_id, 153);
        let disk = filter_event_records(&records, "DISK", EventLevelFilter::All);
        assert_eq!(disk.len(), 2);
        let by_id = filter_event_records(&records, "98", EventLevelFilter::All);
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].provider, "Microsoft-Windows-Ntfs");
    }
}
