//! Live process listing (port of the Processes tab's data source).

use serde::Serialize;
use sysinfo::{ProcessRefreshKind, System, UpdateKind};

#[derive(Clone, Debug, Serialize)]
pub struct ProcessRow {
    pub pid: u32,
    pub name: String,
    /// Percent of total system CPU capacity (0..100), comparable to Task Manager.
    pub cpu_percent: f64,
    pub memory_bytes: u64,
    pub virtual_memory_bytes: u64,
    pub parent_pid: Option<u32>,
    pub exe: Option<String>,
    pub status: String,
    pub start_time: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessSort {
    Cpu,
    Memory,
    Name,
    Pid,
}

pub fn refresh_processes(system: &mut System) {
    system.refresh_processes_specifics(
        ProcessRefreshKind::new()
            .with_cpu()
            .with_memory()
            .with_exe(UpdateKind::OnlyIfNotSet),
    );
}

/// Enumerates every process currently known to `system`, with CPU normalized against the
/// number of logical processors.
pub fn list_processes(system: &System) -> Vec<ProcessRow> {
    let cpu_count = system.cpus().len().max(1) as f64;
    let mut rows: Vec<ProcessRow> = system
        .processes()
        .iter()
        .map(|(pid, process)| {
            let raw_cpu = process.cpu_usage() as f64;
            let cpu_percent = (raw_cpu / cpu_count).clamp(0.0, 100.0);
            ProcessRow {
                pid: pid.as_u32(),
                name: process.name().to_string(),
                cpu_percent,
                memory_bytes: process.memory(),
                virtual_memory_bytes: process.virtual_memory(),
                parent_pid: process.parent().map(|p| p.as_u32()),
                exe: process.exe().map(|p| p.display().to_string()),
                status: status_label(&process.status()),
                start_time: process.start_time(),
            }
        })
        .collect();
    rows.sort_by_key(|r| r.pid);
    rows
}

pub fn sort_processes(rows: &mut [ProcessRow], sort: ProcessSort) {
    match sort {
        ProcessSort::Cpu => rows.sort_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.pid.cmp(&b.pid))
        }),
        ProcessSort::Memory => rows.sort_by(|a, b| {
            b.memory_bytes
                .cmp(&a.memory_bytes)
                .then_with(|| a.pid.cmp(&b.pid))
        }),
        ProcessSort::Name => rows.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.pid.cmp(&b.pid))
        }),
        ProcessSort::Pid => rows.sort_by_key(|r| r.pid),
    }
}

fn status_label(status: &sysinfo::ProcessStatus) -> String {
    use sysinfo::ProcessStatus::*;
    match status {
        Idle => "Idle",
        Run => "Running",
        Sleep => "Sleeping",
        Stop => "Stopped",
        Zombie => "Zombie",
        Tracing => "Tracing",
        Dead => "Dead",
        Wakekill => "Wakekill",
        Waking => "Waking",
        Parked => "Parked",
        LockBlocked => "LockBlocked",
        UninterruptibleDiskSleep => "UninterruptibleDiskSleep",
        _ => "Unknown",
    }
    .to_string()
}

/// True when the process list contains a process with this name (case-insensitive).
pub fn has_process_named(rows: &[ProcessRow], name: &str) -> bool {
    rows.iter().any(|r| r.name.eq_ignore_ascii_case(name))
}

/// CPU percent of the first process matching `name` (case-insensitive), or 0.
pub fn cpu_percent_of(rows: &[ProcessRow], name: &str) -> f64 {
    rows.iter()
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .map(|r| r.cpu_percent)
        .unwrap_or(0.0)
}

/// Formats a process listing as a plain-text table.
pub fn format_table(rows: &[ProcessRow]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:>6}  {:>7}  {:>10}  {:<22} {}\n",
        "PID", "CPU %", "Mem", "Status", "Name"
    ));
    for r in rows {
        out.push_str(&format!(
            "{:>6}  {:>7.1}  {:>10}  {:<22} {}\n",
            r.pid,
            r.cpu_percent,
            tmp_core::formatting::format_bytes_measured(r.memory_bytes as f64),
            truncate(&r.status, 22),
            r.name
        ));
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max.saturating_sub(1)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use sysinfo::System;

    #[test]
    fn live_process_list_contains_current_process() {
        let mut sys = System::new_all();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL + Duration::from_millis(50));
        refresh_processes(&mut sys);
        let rows = list_processes(&sys);
        assert!(!rows.is_empty());
        let me = std::process::id();
        let row = rows.iter().find(|r| r.pid == me).expect("current process must be listed");
        assert!(!row.name.is_empty());
        assert!(row.memory_bytes > 0);
        // PIDs are unique
        let mut pids: Vec<u32> = rows.iter().map(|r| r.pid).collect();
        pids.sort_unstable();
        pids.dedup();
        assert_eq!(pids.len(), rows.len());
    }

    #[test]
    fn sorting_orders_correctly() {
        let rows = vec![
            ProcessRow {
                pid: 3,
                name: "zeta".into(),
                cpu_percent: 1.0,
                memory_bytes: 30,
                virtual_memory_bytes: 0,
                parent_pid: None,
                exe: None,
                status: "Running".into(),
                start_time: 0,
            },
            ProcessRow {
                pid: 1,
                name: "Alpha".into(),
                cpu_percent: 50.0,
                memory_bytes: 10,
                virtual_memory_bytes: 0,
                parent_pid: None,
                exe: None,
                status: "Sleeping".into(),
                start_time: 0,
            },
            ProcessRow {
                pid: 2,
                name: "beta".into(),
                cpu_percent: 25.0,
                memory_bytes: 20,
                virtual_memory_bytes: 0,
                parent_pid: None,
                exe: None,
                status: "Running".into(),
                start_time: 0,
            },
        ];
        let mut cpu = rows.clone();
        sort_processes(&mut cpu, ProcessSort::Cpu);
        assert_eq!(cpu.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![1, 2, 3]);
        let mut mem = rows.clone();
        sort_processes(&mut mem, ProcessSort::Memory);
        assert_eq!(mem.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![3, 2, 1]);
        let mut name = rows.clone();
        sort_processes(&mut name, ProcessSort::Name);
        assert_eq!(name.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![1, 2, 3]);
        let mut pid = rows.clone();
        sort_processes(&mut pid, ProcessSort::Pid);
        assert_eq!(pid.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn lookup_helpers_are_case_insensitive() {
        let rows = vec![ProcessRow {
            pid: 42,
            name: "MsMpEng".into(),
            cpu_percent: 3.5,
            memory_bytes: 1,
            virtual_memory_bytes: 0,
            parent_pid: None,
            exe: None,
            status: "Running".into(),
            start_time: 0,
        }];
        assert!(has_process_named(&rows, "msmpeng"));
        assert!(!has_process_named(&rows, "other"));
        assert_eq!(cpu_percent_of(&rows, "MSMPENG"), 3.5);
        assert_eq!(cpu_percent_of(&rows, "nope"), 0.0);
    }

    #[test]
    fn table_formatting_has_header_and_rows() {
        let rows = vec![ProcessRow {
            pid: 7,
            name: "demo".into(),
            cpu_percent: 12.3,
            memory_bytes: 1024 * 1024,
            virtual_memory_bytes: 0,
            parent_pid: None,
            exe: None,
            status: "Running".into(),
            start_time: 0,
        }];
        let table = format_table(&rows);
        assert!(table.starts_with("   PID    CPU %"));
        assert!(table.contains("demo"));
        assert!(table.contains("1 MB"));
    }
}
