//! Power source, battery level and active power plan for the Energy & Thermals tab.
//! Temperature and fan readings have no sensor backend in this build and stay unknown there.

use serde::Serialize;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct PowerStatus {
    /// None when Windows reports ACLineStatus 255 (unknown).
    pub ac_online: Option<bool>,
    pub battery_present: bool,
    /// None when there is no battery or Windows reports 255 (unknown).
    pub battery_percent: Option<u8>,
    /// None when there is no battery or the charging flag is unknown.
    pub charging: Option<bool>,
    pub active_power_plan: Option<String>,
}

fn plan_display_name(guid: &str, raw_friendly: Option<String>) -> String {
    match guid.to_ascii_lowercase().as_str() {
        "381b4222-f694-41f0-9685-ff5bb260df2e" => "Balanced".to_string(),
        "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c" => "High performance".to_string(),
        "a1841308-3541-4fab-bc81-f71556f20b4a" => "Power saver".to_string(),
        "e9a42b02-d5df-448d-aa00-03f14749eb61" => "Ultimate Performance".to_string(),
        _ => raw_friendly
            .filter(|s| !s.starts_with('@'))
            .unwrap_or_else(|| guid.to_string()),
    }
}

fn active_power_plan() -> Option<String> {
    let schemes = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            "SYSTEM\\CurrentControlSet\\Control\\Power\\User\\PowerSchemes",
            KEY_READ,
        )
        .ok()?;
    let guid: String = schemes.get_value("ActivePowerScheme").ok()?;
    let guid = guid.trim();
    if guid.is_empty() {
        return None;
    }
    let friendly = schemes
        .open_subkey_with_flags(guid, KEY_READ)
        .ok()
        .and_then(|k| k.get_value::<String, _>("FriendlyName").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Some(plan_display_name(guid, friendly))
}

pub fn power_status() -> PowerStatus {
    let mut status = SYSTEM_POWER_STATUS::default();
    let ok = unsafe { GetSystemPowerStatus(&mut status) }.is_ok();
    if !ok {
        return PowerStatus {
            ac_online: None,
            battery_present: false,
            battery_percent: None,
            charging: None,
            active_power_plan: active_power_plan(),
        };
    }
    let ac_online = match status.ACLineStatus {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let battery_present = status.BatteryFlag != 128 && status.BatteryFlag != 255;
    let battery_percent = if battery_present && status.BatteryLifePercent != 255 {
        Some(status.BatteryLifePercent.min(100))
    } else {
        None
    };
    let charging = if battery_present && status.BatteryFlag != 255 {
        Some(status.BatteryFlag & 0x08 != 0)
    } else {
        None
    };
    PowerStatus {
        ac_online,
        battery_present,
        battery_percent,
        charging,
        active_power_plan: active_power_plan(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_power_status_is_consistent() {
        let p = power_status();
        if let Some(percent) = p.battery_percent {
            assert!(percent <= 100);
            assert!(p.battery_present);
        }
        if !p.battery_present {
            assert!(p.battery_percent.is_none());
            assert!(p.charging.is_none());
        }
    }

    #[test]
    fn standard_power_plan_guids_get_friendly_names() {
        assert_eq!(
            plan_display_name("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c", None),
            "High performance"
        );
        assert_eq!(
            plan_display_name("381b4222-f694-41f0-9685-ff5bb260df2e", Some("@resource".into())),
            "Balanced"
        );
        assert_eq!(
            plan_display_name("custom-guid", Some("@resource".into())),
            "custom-guid"
        );
        assert_eq!(
            plan_display_name("custom-guid", Some("My plan".into())),
            "My plan"
        );
    }
}
