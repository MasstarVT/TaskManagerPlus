//! System inventory (port of the System tab's data source): OS/CPU identity from the registry,
//! memory/uptime from sysinfo, volumes from sysinfo + the NTFS dirty-bit query via DeviceIoControl.

use serde::Serialize;
use std::fs;
use sysinfo::{Disks, System};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

const NT_CURRENT_VERSION: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
const CPU0_KEY: &str = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct OsInfo {
    pub product_name: String,
    pub display_version: String,
    pub build: String,
    pub ubr: Option<u32>,
    pub edition_id: String,
}

impl OsInfo {
    pub fn version_string(&self) -> String {
        let mut s = if self.product_name.is_empty() {
            "Windows".to_string()
        } else {
            self.product_name.clone()
        };
        if !self.display_version.is_empty() {
            s.push(' ');
            s.push_str(&self.display_version);
        }
        if !self.build.is_empty() {
            s.push_str(" (build ");
            s.push_str(&self.build);
            if let Some(ubr) = self.ubr {
                s.push('.');
                s.push_str(&ubr.to_string());
            }
            s.push(')');
        }
        s
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct VolumeInfo {
    /// Drive label without trailing slash, e.g. "C:".
    pub primary: String,
    pub mount_point: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub percent_used: f64,
    pub is_removable: bool,
    /// None when the dirty-bit query couldn't run (e.g. not elevated) - never fabricated.
    pub dirty: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SystemSpecs {
    pub host_name: String,
    pub os: OsInfo,
    pub cpu_name: String,
    pub cpu_identifier: String,
    pub cpu_rated_mhz: u32,
    pub cpu_physical_cores: usize,
    pub cpu_logical_processors: usize,
    pub total_memory_bytes: u64,
    pub uptime_seconds: u64,
    pub boot_time_unix: u64,
    pub volumes: Vec<VolumeInfo>,
}

/// Reads a REG_SZ/REG_EXPAND_SZ value from HKLM\<path>, None when missing/unreadable.
pub fn reg_string(path: &str, name: &str) -> Option<String> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(path, KEY_READ)
        .ok()?;
    let v: String = key.get_value(name).ok()?;
    Some(v)
}

/// Reads a REG_DWORD value from HKLM\<path>.
pub fn reg_u32(path: &str, name: &str) -> Option<u32> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(path, KEY_READ)
        .ok()?;
    key.get_value(name).ok()
}

/// Reads a REG_BINARY value from HKLM\<path>.
pub fn reg_binary(path: &str, name: &str) -> Option<Vec<u8>> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(path, KEY_READ)
        .ok()?;
    key.get_raw_value(name).ok().map(|v| v.bytes)
}

pub fn os_info() -> OsInfo {
    let product_name = reg_string(NT_CURRENT_VERSION, "ProductName").unwrap_or_default();
    let display_version =
        reg_string(NT_CURRENT_VERSION, "DisplayVersion").unwrap_or_default();
    let build = reg_string(NT_CURRENT_VERSION, "CurrentBuild").unwrap_or_default();
    let ubr = reg_u32(NT_CURRENT_VERSION, "UBR");
    let edition_id = reg_string(NT_CURRENT_VERSION, "EditionID").unwrap_or_default();
    OsInfo {
        product_name,
        display_version,
        build,
        ubr,
        edition_id,
    }
}

/// Reads the registry Run key state to decide whether a reboot is pending
/// (CBS RebootPending, Windows Update RebootRequired, or PendingFileRenameOperations).
pub fn reboot_pending() -> bool {
    let cbs = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Component Based Servicing\\RebootPending",
            KEY_READ,
        )
        .is_ok();
    if cbs {
        return true;
    }
    let wu = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WindowsUpdate\\Auto Update\\RebootRequired",
            KEY_READ,
        )
        .is_ok();
    if wu {
        return true;
    }
    reg_binary(
        "SYSTEM\\CurrentControlSet\\Control\\Session Manager",
        "PendingFileRenameOperations",
    )
    .is_some_and(|bytes| !bytes.is_empty())
}

const FSCTL_IS_VOLUME_DIRTY: u32 = 0x0009_0078;

/// Queries the NTFS dirty bit for a volume root like "C:". Returns None when the query
/// cannot run (typically a non-elevated process or a non-NTFS/removable volume).
pub fn volume_dirty_bit(primary: &str) -> Option<bool> {
    if primary.len() != 2 || !primary.ends_with(':') {
        return None;
    }
    let device = format!("\\\\.\\{primary}");
    let wide: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    unsafe {
        let handle = CreateFileW(
            windows::core::PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            HANDLE::default(),
        )
        .ok()?;
        let mut out: u32 = 0;
        let mut bytes_returned: u32 = 0;
        let ok = DeviceIoControl(
            handle,
            FSCTL_IS_VOLUME_DIRTY,
            None,
            0,
            Some(&mut out as *mut u32 as *mut core::ffi::c_void),
            std::mem::size_of::<u32>() as u32,
            Some(&mut bytes_returned),
            None,
        );
        let _ = CloseHandle(handle);
        ok.ok().map(|_| {
            // ERROR_LOG_FILE_FULL (0x70) / dirty status is represented in the low bit of the
            // returned DWORD (1 = dirty, 0 = clean) when the call succeeds.
            out != 0
        })
    }
}

/// Builds the volume list from a sysinfo disk snapshot.
pub fn volumes_from_disks(disks: &Disks) -> Vec<VolumeInfo> {
    let mut volumes: Vec<VolumeInfo> = disks
        .list()
        .iter()
        .map(|d| {
            let mount = d.mount_point().display().to_string();
            let primary = normalize_primary(&mount);
            let total = d.total_space();
            let available = d.available_space();
            let percent_used = if total > 0 {
                (total.saturating_sub(available)) as f64 * 100.0 / total as f64
            } else {
                0.0
            };
            let file_system = d.file_system().to_string_lossy().to_string();
            let is_removable = d.is_removable();
            let dirty = if !is_removable {
                volume_dirty_bit(&primary)
            } else {
                None
            };
            VolumeInfo {
                primary,
                mount_point: mount,
                file_system,
                total_bytes: total,
                available_bytes: available,
                percent_used,
                is_removable,
                dirty,
            }
        })
        .collect();
    volumes.sort_by(|a, b| a.primary.cmp(&b.primary));
    volumes
}

/// "C:\\" -> "C:"; keeps other mount points intact minus a trailing separator.
pub fn normalize_primary(mount_point: &str) -> String {
    let trimmed = mount_point.trim_end_matches(['\\', '/']);
    if trimmed.len() == 1 && trimmed.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        format!("{trimmed}:")
    } else if trimmed.len() == 2 && trimmed.ends_with(':') {
        trimmed.to_string()
    } else if trimmed.is_empty() {
        mount_point.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Complete system inventory snapshot.
pub fn system_specs() -> SystemSpecs {
    let system = System::new_all();
    let host_name = System::host_name().unwrap_or_default();
    let cpu_name = reg_string(CPU0_KEY, "ProcessorNameString")
        .unwrap_or_else(|| system.cpus().first().map(|c| c.brand().to_string()).unwrap_or_default())
        .trim()
        .to_string();
    let cpu_identifier = reg_string(CPU0_KEY, "Identifier").unwrap_or_default();
    let cpu_rated_mhz = reg_u32(CPU0_KEY, "~MHz").unwrap_or(0);
    let cpu_logical_processors = system.cpus().len();
    let cpu_physical_cores = system
        .physical_core_count()
        .unwrap_or(cpu_logical_processors);
    let total_memory_bytes = system.total_memory();
    let uptime_seconds = System::uptime();
    let boot_time_unix = System::boot_time();
    let disks = Disks::new_with_refreshed_list();
    let volumes = volumes_from_disks(&disks);

    SystemSpecs {
        host_name,
        os: os_info(),
        cpu_name,
        cpu_identifier,
        cpu_rated_mhz,
        cpu_physical_cores,
        cpu_logical_processors,
        total_memory_bytes,
        uptime_seconds,
        boot_time_unix,
        volumes,
    }
}

pub fn format_specs_text(specs: &SystemSpecs) -> String {
    use tmp_core::formatting::{format_bytes, format_span};
    let mut out = String::new();
    out.push_str(&format!("Host:      {}\n", specs.host_name));
    out.push_str(&format!("OS:        {}\n", specs.os.version_string()));
    out.push_str(&format!("CPU:       {} ({}, {} MHz)\n", specs.cpu_name, specs.cpu_identifier, specs.cpu_rated_mhz));
    out.push_str(&format!(
        "Cores:     {} physical / {} logical\n",
        specs.cpu_physical_cores, specs.cpu_logical_processors
    ));
    out.push_str(&format!(
        "Memory:    {}\n",
        format_bytes(specs.total_memory_bytes as f64)
    ));
    out.push_str(&format!(
        "Uptime:    {}\n",
        format_span(std::time::Duration::from_secs(specs.uptime_seconds))
    ));
    out.push_str("Volumes:\n");
    for v in &specs.volumes {
        let dirty = match v.dirty {
            Some(true) => "dirty",
            Some(false) => "clean",
            None => "dirty-bit unknown",
        };
        out.push_str(&format!(
            "  {} {:<6} {} free of {} ({:.1}% used) {}{}\n",
            v.primary,
            v.file_system,
            format_bytes(v.available_bytes as f64),
            format_bytes(v.total_bytes as f64),
            v.percent_used,
            dirty,
            if v.is_removable { " removable" } else { "" }
        ));
    }
    out
}

/// Lightweight sanity check used by CLI startup and tests: the settings directory is fine to
/// create and write, otherwise report the OS error.
pub fn ensure_dir(path: &std::path::Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_primary_handles_drive_roots() {
        assert_eq!(normalize_primary("C:\\"), "C:");
        assert_eq!(normalize_primary("C:"), "C:");
        assert_eq!(normalize_primary("D:\\"), "D:");
        assert_eq!(normalize_primary(""), "");
        assert_eq!(normalize_primary("\\\\?\\Volume{abc}\\"), "\\\\?\\Volume{abc}");
    }

    #[test]
    fn live_os_info_is_populated() {
        let os = os_info();
        assert!(!os.product_name.is_empty(), "ProductName should be readable");
        assert!(!os.build.is_empty(), "CurrentBuild should be readable");
        let v = os.version_string();
        assert!(v.contains("Windows"));
        assert!(v.contains("build"));
    }

    #[test]
    fn live_specs_have_cpu_memory_and_volumes() {
        let specs = system_specs();
        assert!(!specs.host_name.is_empty());
        assert!(!specs.cpu_name.is_empty());
        assert!(specs.cpu_logical_processors >= 1);
        assert!(specs.cpu_physical_cores >= 1);
        assert!(specs.total_memory_bytes > 512 * 1024 * 1024);
        assert!(specs.uptime_seconds > 0);
        assert!(!specs.volumes.is_empty());
        let system_volume = specs.volumes.iter().find(|v| !v.is_removable);
        assert!(system_volume.is_some(), "expected a fixed disk volume");
        for v in &specs.volumes {
            assert!(v.total_bytes > 0);
            assert!(v.percent_used >= 0.0 && v.percent_used <= 100.0);
            assert!(v.primary.contains(':') || v.primary.starts_with("\\\\"));
        }
    }

    #[test]
    fn dirty_bit_query_never_panics() {
        let _ = volume_dirty_bit("C:");
        let _ = volume_dirty_bit("not-a-drive");
        assert_eq!(volume_dirty_bit("Z:"), None);
    }

    #[test]
    fn reboot_pending_returns_a_bool() {
        let _ = reboot_pending();
    }

    #[test]
    fn registry_helpers_read_known_values() {
        assert!(reg_string("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion", "ProductName").is_some());
        assert!(reg_string("SOFTWARE\\Nope\\DoesNotExist", "X").is_none());
        assert!(reg_u32("SOFTWARE\\Nope\\DoesNotExist", "X").is_none());
    }
}
