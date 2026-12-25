//! Registry-backed security posture: Defender real-time protection state, Windows
//! Firewall profiles, UAC and Secure Boot. Values that are absent or unreadable stay
//! `None` so the UI shows them as unknown instead of guessing.

use serde::Serialize;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SecuritySnapshot {
    pub defender_realtime_enabled: Option<bool>,
    pub firewall_domain_enabled: Option<bool>,
    pub firewall_private_enabled: Option<bool>,
    pub firewall_public_enabled: Option<bool>,
    pub uac_enabled: Option<bool>,
    pub secure_boot_enabled: Option<bool>,
}

fn read_dword(path: &str, name: &str) -> Option<u32> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(path, KEY_READ)
        .ok()?;
    key.get_value(name).ok()
}

fn flag(path: &str, name: &str) -> Option<bool> {
    read_dword(path, name).map(|v| v != 0)
}

fn defender_realtime_enabled() -> Option<bool> {
    let policy = read_dword(
        "SOFTWARE\\Policies\\Microsoft\\Windows Defender\\Real-Time Protection",
        "DisableRealtimeMonitoring",
    );
    let local = read_dword(
        "SOFTWARE\\Microsoft\\Windows Defender\\Real-Time Protection",
        "DisableRealtimeMonitoring",
    );
    if policy.is_none() && local.is_none() {
        return None;
    }
    let disabled = policy == Some(1) || local == Some(1);
    Some(!disabled)
}

pub fn collect() -> SecuritySnapshot {
    let firewall = |profile: &str| {
        flag(
            &format!(
                "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\{profile}"
            ),
            "EnableFirewall",
        )
    };
    SecuritySnapshot {
        defender_realtime_enabled: defender_realtime_enabled(),
        firewall_domain_enabled: firewall("DomainProfile"),
        firewall_private_enabled: firewall("StandardProfile"),
        firewall_public_enabled: firewall("PublicProfile"),
        uac_enabled: flag(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System",
            "EnableLUA",
        ),
        secure_boot_enabled: flag(
            "SYSTEM\\CurrentControlSet\\Control\\SecureBoot\\State",
            "UEFISecureBootEnabled",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_security_snapshot_reads_registry_without_panicking() {
        let snap = collect();
        // UAC is on by default on supported Windows installs, but tolerate unusual setups.
        assert!(snap.uac_enabled.is_none() || snap.uac_enabled == Some(true));
        assert!(snap.firewall_domain_enabled.is_none() || snap.firewall_domain_enabled == Some(true) || snap.firewall_domain_enabled == Some(false));
    }
}
