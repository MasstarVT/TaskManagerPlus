//! Devices and drivers inventory: present PnP devices via SetupAPI, installed kernel
//! driver services via the Services registry key, and a known-problem driver scan over
//! the driver files in System32\drivers.

use serde::Serialize;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use tmp_core::known_drivers::KnownProblemDrivers;
use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceRegistryPropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
    SPDRP_CLASS, SPDRP_DEVICEDESC, SPDRP_DRIVER, SPDRP_MFG,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DeviceRow {
    pub class: String,
    pub manufacturer: String,
    pub description: String,
    pub driver_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DriverServiceRow {
    pub name: String,
    pub display_name: String,
    pub start_type: String,
    pub image_path: String,
    pub file_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FlaggedDriver {
    pub file_name: String,
    pub file_version: Option<String>,
    pub path: String,
    pub category: String,
    pub description: String,
    pub evidence_url: Option<String>,
    pub version_bounds: Option<String>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn decode_utf16_bytes(bytes: &[u8]) -> String {
    let words: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|&w| w != 0)
        .collect();
    String::from_utf16_lossy(&words).trim().to_string()
}

unsafe fn property_string(
    set: HDEVINFO,
    data: &SP_DEVINFO_DATA,
    property: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut buf = vec![0u8; 2048];
    let mut required = 0u32;
    let mut data_type = 0u32;
    SetupDiGetDeviceRegistryPropertyW(
        set,
        data,
        property,
        Some(&mut data_type),
        Some(&mut buf),
        Some(&mut required),
    )
    .ok()?;
    // 1 = REG_SZ, 2 = REG_EXPAND_SZ, 7 = REG_MULTI_SZ
    if !matches!(data_type, 1 | 2 | 7) {
        return None;
    }
    let text = decode_utf16_bytes(&buf);
    (!text.is_empty()).then_some(text)
}

/// Lists every currently present device with its class, manufacturer and driver key.
pub fn list_devices() -> Vec<DeviceRow> {
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(
            None,
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        ) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        let mut index = 0u32;
        loop {
            let mut data = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, index, &mut data).is_err() {
                break;
            }
            index += 1;
            let class = property_string(set, &data, SPDRP_CLASS).unwrap_or_default();
            let description = property_string(set, &data, SPDRP_DEVICEDESC).unwrap_or_default();
            if class.is_empty() && description.is_empty() {
                continue;
            }
            rows.push(DeviceRow {
                class,
                manufacturer: property_string(set, &data, SPDRP_MFG).unwrap_or_default(),
                description,
                driver_key: property_string(set, &data, SPDRP_DRIVER),
            });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        rows.sort_by_key(|d| {
            let class_key = if d.class.is_empty() {
                "\u{10FFFF}".to_string()
            } else {
                d.class.to_ascii_lowercase()
            };
            (class_key, d.description.to_ascii_lowercase())
        });
        rows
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

/// Extracts the `.sys` file name from a driver ImagePath such as
/// `\SystemRoot\System32\drivers\foo.sys` or `\??\C:\Windows\System32\drivers\foo.sys`.
pub fn extract_file_name(image_path: &str) -> String {
    let trimmed = image_path.trim().trim_matches('"');
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    base.to_string()
}

/// Lists installed kernel-mode and file-system driver services from the registry.
pub fn list_driver_services() -> Vec<DriverServiceRow> {
    let Ok(services) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags("SYSTEM\\CurrentControlSet\\Services", KEY_READ)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for name in services.enum_keys().flatten() {
        let Ok(sub) = services.open_subkey_with_flags(&name, KEY_READ) else {
            continue;
        };
        let Some(service_type) = sub.get_value::<u32, _>("Type").ok() else {
            continue;
        };
        let base = service_type & 0x0F;
        if base != 1 && base != 2 {
            continue;
        }
        let image_path = sub
            .get_value::<String, _>("ImagePath")
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if image_path.is_empty() {
            continue;
        }
        let display_name = sub
            .get_value::<String, _>("DisplayName")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.clone());
        let start_type = sub
            .get_value::<u32, _>("Start")
            .ok()
            .map(start_type_name)
            .unwrap_or("Unknown")
            .to_string();
        rows.push(DriverServiceRow {
            name,
            display_name,
            start_type,
            file_name: extract_file_name(&image_path),
            image_path,
        });
    }
    rows.sort_by_key(|a| a.name.to_ascii_lowercase());
    rows
}

/// Reads the fixed file version (`a.b.c.d`) from a PE file, if present.
pub fn file_version(path: &Path) -> Option<String> {
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let len = GetFileVersionInfoSizeW(PCWSTR(wide_path.as_ptr()), None);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        GetFileVersionInfoW(
            PCWSTR(wide_path.as_ptr()),
            0,
            len,
            buf.as_mut_ptr() as *mut c_void,
        )
        .ok()?;
        let sub = wide("\\");
        let mut ptr: *mut c_void = std::ptr::null_mut();
        let mut size = 0u32;
        let ok = VerQueryValueW(
            buf.as_ptr() as *const c_void,
            PCWSTR(sub.as_ptr()),
            &mut ptr,
            &mut size,
        );
        if !ok.as_bool() || ptr.is_null() || size < 16 {
            return None;
        }
        let bytes = ptr as *const u8;
        let ms = std::ptr::read_unaligned(bytes.add(8) as *const u32);
        let ls = std::ptr::read_unaligned(bytes.add(12) as *const u32);
        Some(format!(
            "{}.{}.{}.{}",
            ms >> 16,
            ms & 0xFFFF,
            ls >> 16,
            ls & 0xFFFF
        ))
    }
}

/// Scans `dir` for `.sys` files matching the known-problem list.
pub fn scan_dir(dir: &Path, known: &KnownProblemDrivers) -> Vec<FlaggedDriver> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !file_name.to_ascii_lowercase().ends_with(".sys") {
            continue;
        }
        let version = file_version(&path);
        let Some(known_entry) = known.match_file(file_name, version.as_deref()) else {
            continue;
        };
        rows.push(FlaggedDriver {
            file_name: file_name.to_string(),
            file_version: version,
            path: path.display().to_string(),
            category: known_entry.category.clone(),
            description: known_entry.description.clone(),
            evidence_url: known_entry.evidence_url.clone(),
            version_bounds: known_entry.version_bounds_text(),
        });
    }
    rows.sort_by_key(|a| a.file_name.to_ascii_lowercase());
    rows
}

/// Scans the live `System32\drivers` folder against the known-problem list.
pub fn scan_known_problem_drivers(known: &KnownProblemDrivers) -> Vec<FlaggedDriver> {
    let windows_dir = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("C:\\Windows"));
    scan_dir(&windows_dir.join("System32").join("drivers"), known)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmp_core::known_drivers::KnownProblemDrivers;

    #[test]
    fn extract_file_name_handles_common_image_paths() {
        assert_eq!(
            extract_file_name("\\SystemRoot\\System32\\drivers\\foo.sys"),
            "foo.sys"
        );
        assert_eq!(
            extract_file_name("\\??\\C:\\Windows\\System32\\drivers\\bar.sys"),
            "bar.sys"
        );
        assert_eq!(extract_file_name("\"C:\\drivers\\baz.sys\""), "baz.sys");
        assert_eq!(extract_file_name("plain.sys"), "plain.sys");
    }

    #[test]
    fn live_device_and_driver_lists_are_usable() {
        let devices = list_devices();
        assert!(!devices.is_empty(), "expected present PnP devices");
        for device in &devices {
            assert!(!device.class.is_empty() || !device.description.is_empty());
        }
        let drivers = list_driver_services();
        assert!(!drivers.is_empty(), "expected kernel driver services");
        for driver in &drivers {
            assert!(!driver.name.is_empty());
            assert!(!driver.image_path.is_empty());
            assert!(!driver.file_name.is_empty());
        }
    }

    #[test]
    fn scan_dir_flags_only_known_driver_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("gdrv.sys"), b"not a real PE").unwrap();
        fs::write(dir.path().join("safe.sys"), b"not a real PE").unwrap();
        fs::write(dir.path().join("notes.txt"), b"ignored").unwrap();
        let known = KnownProblemDrivers::load(None);
        let flagged = scan_dir(dir.path(), &known);
        assert_eq!(flagged.len(), 1);
        assert_eq!(flagged[0].file_name, "gdrv.sys");
        assert!(flagged[0].version_bounds.is_none());
        assert_eq!(flagged[0].category, "Vulnerable vendor utility driver");
    }
}
