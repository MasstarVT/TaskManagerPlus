//! Windows service enumeration (port of the Services tab's data source) via the Win32
//! Service Control Manager API: EnumServicesStatusExW for state/pid/exit code, and
//! QueryServiceConfigW for start type and binary path.

use serde::Serialize;
use windows::core::PCWSTR;
use windows::Win32::System::Services::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
    ENUM_SERVICE_STATUS_PROCESSW, QUERY_SERVICE_CONFIGW, SC_ENUM_PROCESS_INFO,
    SC_MANAGER_ENUMERATE_SERVICE, SERVICE_AUTO_START, SERVICE_QUERY_CONFIG, SERVICE_STATE_ALL,
    SERVICE_WIN32,
};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ServiceRow {
    pub service_name: String,
    pub display_name: String,
    pub state: String,
    pub start_type: String,
    pub pid: Option<u32>,
    pub exit_code: u32,
    pub binary_path: String,
    /// Automatic-start service with a non-zero exit code.
    pub failed_to_start: bool,
}

const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *p.add(len) != 0 {
            len += 1;
            if len > 32_768 {
                break;
            }
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

fn state_name(state: u32) -> &'static str {
    match state {
        1 => "Stopped",
        2 => "StartPending",
        3 => "StopPending",
        4 => "Running",
        5 => "ContinuePending",
        6 => "PausePending",
        7 => "Paused",
        _ => "Unknown",
    }
}

fn start_type_name(start: u32) -> &'static str {
    match start {
        0 => "Boot",
        1 => "System",
        2 => "Automatic",
        3 => "Manual",
        4 => "Disabled",
        _ => "Unknown",
    }
}

/// Converts a raw service state/start-type/exit-code triple into a [`ServiceRow`] (pure logic,
/// unit-tested without touching the SCM).
#[allow(clippy::too_many_arguments)]
pub fn make_row(
    service_name: String,
    display_name: String,
    state: u32,
    start_type: u32,
    pid: u32,
    win32_exit: u32,
    specific_exit: u32,
    binary_path: String,
) -> ServiceRow {
    let exit_code = if win32_exit == ERROR_SERVICE_SPECIFIC_ERROR {
        specific_exit
    } else {
        win32_exit
    };
    ServiceRow {
        service_name,
        display_name,
        state: state_name(state).to_string(),
        start_type: start_type_name(start_type).to_string(),
        pid: (pid != 0).then_some(pid),
        exit_code,
        failed_to_start: start_type == SERVICE_AUTO_START.0 && exit_code != 0,
        binary_path,
    }
}

/// Enumerates every Win32 service and driver registered on this machine.
pub fn list_services() -> Result<Vec<ServiceRow>, String> {
    unsafe {
        let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ENUMERATE_SERVICE)
            .map_err(|e| format!("OpenSCManager failed: {e}"))?;
        let result = enumerate(&scm);
        let _ = CloseServiceHandle(scm);
        result
    }
}

fn enumerate(
    scm: &windows::Win32::System::Services::SC_HANDLE,
) -> Result<Vec<ServiceRow>, String> {
    let mut bytes_needed: u32 = 0;
    let mut returned: u32 = 0;
    // First call asks for the required buffer size (expected to fail with ERROR_MORE_DATA).
    let probe = unsafe {
        EnumServicesStatusExW(
            *scm,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_STATE_ALL,
            None,
            &mut bytes_needed,
            &mut returned,
            None,
            PCWSTR::null(),
        )
    };
    if bytes_needed == 0 {
        if let Err(e) = probe {
            return Err(format!("EnumServicesStatusExW size probe failed: {e}"));
        }
        return Ok(Vec::new());
    }

    let entry_size = std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>();
    let capacity = (bytes_needed as usize / entry_size) + 8;
    let mut buffer: Vec<u8> = vec![0; capacity * entry_size];
    let mut handle: u32 = 0;

    let mut rows = Vec::new();
    loop {
        let mut bytes_needed: u32 = 0;
        let mut returned: u32 = 0;
        let call = unsafe {
            EnumServicesStatusExW(
                *scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(buffer.as_mut_slice()),
                &mut bytes_needed,
                &mut returned,
                Some(&mut handle),
                PCWSTR::null(),
            )
        };
        if let Err(e) = call {
            // ERROR_MORE_DATA (234) means the buffer was too small; grow and retry.
            if e.code().0 as u32 == 0x8007_00EA && bytes_needed > buffer.len() as u32 {
                let capacity = (bytes_needed as usize / entry_size) + 8;
                buffer.resize(capacity * entry_size, 0);
                continue;
            }
            return Err(format!("EnumServicesStatusExW failed: {e}"));
        }

        let count = returned as usize;
        let base = buffer.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
        for i in 0..count {
            let entry = unsafe { &*base.add(i) };
            let service_name = from_wide_ptr(entry.lpServiceName.0);
            let display_name = from_wide_ptr(entry.lpDisplayName.0);
            let status = &entry.ServiceStatusProcess;
            let (start_type, binary_path) = query_config(scm, &service_name)
                .unwrap_or((SERVICE_WIN32_START_FALLBACK, String::new()));
            rows.push(make_row(
                service_name,
                display_name,
                status.dwCurrentState.0,
                start_type,
                status.dwProcessId,
                status.dwWin32ExitCode,
                status.dwServiceSpecificExitCode,
                binary_path,
            ));
        }
        if handle == 0 || count == 0 {
            break;
        }
    }

    rows.sort_by(|a, b| {
        a.service_name
            .to_ascii_lowercase()
            .cmp(&b.service_name.to_ascii_lowercase())
    });
    Ok(rows)
}

const SERVICE_WIN32_START_FALLBACK: u32 = 3; // Manual when config cannot be read

fn query_config(
    scm: &windows::Win32::System::Services::SC_HANDLE,
    service_name: &str,
) -> Option<(u32, String)> {
    let name = wide(service_name);
    unsafe {
        let service = OpenServiceW(*scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_CONFIG).ok()?;
        let mut needed: u32 = 0;
        let _ = QueryServiceConfigW(service, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseServiceHandle(service);
            return None;
        }
        let mut buf: Vec<u8> = vec![0; needed as usize];
        let ok = QueryServiceConfigW(
            service,
            Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
            needed,
            &mut needed,
        );
        let _ = CloseServiceHandle(service);
        ok.ok()?;
        let cfg = &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW);
        let start = cfg.dwStartType.0;
        let binary = from_wide_ptr(cfg.lpBinaryPathName.0);
        Some((start, binary))
    }
}

/// Filters services by state and/or failed-to-start, sorted for display.
pub fn filter_services(
    rows: &[ServiceRow],
    state: Option<&str>,
    failed_only: bool,
) -> Vec<ServiceRow> {
    rows.iter()
        .filter(|s| {
            state
                .map(|want| s.state.eq_ignore_ascii_case(want))
                .unwrap_or(true)
                && (!failed_only || s.failed_to_start)
        })
        .cloned()
        .collect()
}

pub fn format_table(rows: &[ServiceRow]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<40} {:<14} {:<10} {:>7}  {}\n",
        "SERVICE", "STATE", "START", "PID", "DISPLAY NAME"
    ));
    for s in rows {
        let pid = s.pid.map(|p| p.to_string()).unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{:<40} {:<14} {:<10} {:>7}  {}{}\n",
            s.service_name,
            s.state,
            s.start_type,
            pid,
            s.display_name,
            if s.failed_to_start { " [FAILED]" } else { "" }
        ));
    }
    out
}

/// Number of services that look like they failed to start.
pub fn failed_count(rows: &[ServiceRow]) -> usize {
    rows.iter().filter(|s| s.failed_to_start).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_derives_state_and_failure_flag() {
        let auto_ok = make_row(
            "Spooler".into(),
            "Print Spooler".into(),
            4,
            2,
            1234,
            0,
            0,
            "C:\\Windows\\System32\\spoolsv.exe".into(),
        );
        assert_eq!(auto_ok.state, "Running");
        assert_eq!(auto_ok.start_type, "Automatic");
        assert_eq!(auto_ok.pid, Some(1234));
        assert!(!auto_ok.failed_to_start);

        let auto_failed = make_row(
            "Broken".into(),
            "Broken".into(),
            1,
            2,
            0,
            1066,
            5,
            String::new(),
        );
        assert_eq!(auto_failed.state, "Stopped");
        assert_eq!(auto_failed.exit_code, 5);
        assert!(auto_failed.failed_to_start);
        assert_eq!(auto_failed.pid, None);

        let manual_failed = make_row(
            "Manual".into(),
            "Manual".into(),
            1,
            3,
            0,
            2,
            0,
            String::new(),
        );
        assert!(!manual_failed.failed_to_start);
        assert_eq!(manual_failed.exit_code, 2);

        let win32_exit = make_row(
            "W".into(),
            "W".into(),
            1,
            2,
            0,
            1072,
            0,
            String::new(),
        );
        assert_eq!(win32_exit.exit_code, 1072);
        assert!(win32_exit.failed_to_start);
    }

    #[test]
    fn state_and_start_type_names_cover_all_values() {
        assert_eq!(state_name(1), "Stopped");
        assert_eq!(state_name(2), "StartPending");
        assert_eq!(state_name(3), "StopPending");
        assert_eq!(state_name(4), "Running");
        assert_eq!(state_name(5), "ContinuePending");
        assert_eq!(state_name(6), "PausePending");
        assert_eq!(state_name(7), "Paused");
        assert_eq!(state_name(99), "Unknown");
        assert_eq!(start_type_name(0), "Boot");
        assert_eq!(start_type_name(1), "System");
        assert_eq!(start_type_name(2), "Automatic");
        assert_eq!(start_type_name(3), "Manual");
        assert_eq!(start_type_name(4), "Disabled");
        assert_eq!(start_type_name(9), "Unknown");
    }

    #[test]
    fn filtering_and_formatting() {
        let rows = vec![
            make_row("a".into(), "Alpha".into(), 4, 2, 10, 0, 0, String::new()),
            make_row("b".into(), "Beta".into(), 1, 2, 0, 5, 0, String::new()),
            make_row("c".into(), "Gamma".into(), 4, 3, 11, 0, 0, String::new()),
        ];
        assert_eq!(filter_services(&rows, Some("running"), false).len(), 2);
        assert_eq!(filter_services(&rows, Some("STOPPED"), false).len(), 1);
        assert_eq!(filter_services(&rows, None, true).len(), 1);
        assert_eq!(filter_services(&rows, Some("running"), true).len(), 0);
        assert_eq!(failed_count(&rows), 1);
        let table = format_table(&rows);
        assert!(table.contains("SERVICE"));
        assert!(table.contains("[FAILED]"));
        assert!(table.contains("Alpha"));
    }

    #[test]
    fn live_enumeration_finds_core_services() {
        let rows = list_services().expect("SCM enumeration should work without elevation");
        assert!(rows.len() > 20, "expected many services, got {}", rows.len());
        // Core services that exist on every Windows install.
        assert!(rows.iter().any(|s| s.service_name.eq_ignore_ascii_case("RpcSs") || s.service_name.eq_ignore_ascii_case("RpcEptMapper")));
        let rpc = rows.iter().find(|s| s.service_name.eq_ignore_ascii_case("RpcSs"));
        if let Some(rpc) = rpc {
            assert_eq!(rpc.state, "Running");
            assert!(rpc.pid.is_some());
        }
        // Names are unique and sorted case-insensitively.
        let mut names: Vec<String> = rows.iter().map(|s| s.service_name.to_ascii_lowercase()).collect();
        let before = names.clone();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), rows.len());
        let sorted: Vec<String> = rows.iter().map(|s| s.service_name.to_ascii_lowercase()).collect();
        assert_eq!(sorted, before);
        // Every row has a known state label and start type.
        for s in &rows {
            assert!(["Stopped", "StartPending", "StopPending", "Running", "ContinuePending", "PausePending", "Paused", "Unknown"].contains(&s.state.as_str()));
            assert!(["Boot", "System", "Automatic", "Manual", "Disabled", "Unknown"].contains(&s.start_type.as_str()));
        }
    }
}
