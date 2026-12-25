//! Display adapters from the Windows display class registry key.
//!
//! This lists the installed adapters and their driver packages. Live GPU utilization,
//! VRAM and temperature are not collected in this build, so the UI shows those as unknown.

use serde::Serialize;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

const DISPLAY_CLASS_KEY: &str =
    "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GpuAdapter {
    pub name: String,
    pub vendor: String,
    pub driver_version: String,
    pub driver_date: String,
    pub driver_key: String,
}

fn read_string(key: &RegKey, name: &str) -> Option<String> {
    key.get_value::<String, _>(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Enumerates every display adapter entry that has a driver description.
pub fn list_gpu_adapters() -> Vec<GpuAdapter> {
    let Ok(class) = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(DISPLAY_CLASS_KEY, KEY_READ)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for key_name in class.enum_keys().flatten() {
        if !key_name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(sub) = class.open_subkey_with_flags(&key_name, KEY_READ) else {
            continue;
        };
        let Some(name) = read_string(&sub, "DriverDesc") else {
            continue;
        };
        rows.push(GpuAdapter {
            name,
            vendor: read_string(&sub, "ProviderName").unwrap_or_default(),
            driver_version: read_string(&sub, "DriverVersion").unwrap_or_default(),
            driver_date: read_string(&sub, "DriverDate").unwrap_or_default(),
            driver_key: key_name,
        });
    }
    rows.sort_by_key(|a| a.name.to_ascii_lowercase());
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_gpu_enumeration_never_panics_and_rows_are_named() {
        let adapters = list_gpu_adapters();
        assert!(!adapters.is_empty(), "expected at least one display adapter");
        for adapter in &adapters {
            assert!(!adapter.name.is_empty());
            assert!(!adapter.driver_key.is_empty());
        }
    }
}
