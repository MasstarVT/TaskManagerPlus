//! Startup inventory: registry Run/RunOnce keys plus Startup folders, with the
//! StartupApproved enable/disable flag (port of the Startup tab's data source).

use serde::Serialize;
use std::fs;
use std::path::PathBuf;
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
};
use winreg::{RegKey, HKEY};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StartupItem {
    pub name: String,
    pub command: String,
    pub source: String,
    pub enabled: bool,
}

struct RunLocation {
    source: &'static str,
    hive: HKEY,
    key: &'static str,
    approved_key: &'static str,
    view_32: bool,
}

const RUN_LOCATIONS: &[RunLocation] = &[
    RunLocation {
        source: "HKCU\\Run",
        hive: HKEY_CURRENT_USER,
        key: "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        approved_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
        view_32: false,
    },
    RunLocation {
        source: "HKLM\\Run",
        hive: HKEY_LOCAL_MACHINE,
        key: "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        approved_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
        view_32: false,
    },
    RunLocation {
        source: "HKLM\\Run (32-bit)",
        hive: HKEY_LOCAL_MACHINE,
        key: "Software\\Microsoft\\Windows\\CurrentVersion\\Run",
        approved_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
        view_32: true,
    },
    RunLocation {
        source: "HKCU\\RunOnce",
        hive: HKEY_CURRENT_USER,
        key: "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
        approved_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\RunOnce",
        view_32: false,
    },
    RunLocation {
        source: "HKLM\\RunOnce",
        hive: HKEY_LOCAL_MACHINE,
        key: "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce",
        approved_key: "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\RunOnce",
        view_32: false,
    },
];

fn read_approved_disabled(hive: HKEY, approved_key: &str, name: &str, view_32: bool) -> bool {
    let flags = KEY_READ
        | if view_32 {
            KEY_WOW64_32KEY
        } else {
            KEY_WOW64_64KEY
        };
    let Ok(key) = RegKey::predef(hive).open_subkey_with_flags(approved_key, flags) else {
        return false;
    };
    // The StartupApproved value is a binary blob whose first byte is 0x02 (enabled) or
    // 0x03 (disabled); other bytes are timestamp/checksum noise.
    match key.get_raw_value(name) {
        Ok(raw) if !raw.bytes.is_empty() => raw.bytes[0] == 0x03,
        _ => false,
    }
}

fn read_run_key(loc: &RunLocation) -> Vec<StartupItem> {
    let flags = KEY_READ
        | if loc.view_32 {
            KEY_WOW64_32KEY
        } else {
            KEY_WOW64_64KEY
        };
    let Ok(key) = RegKey::predef(loc.hive).open_subkey_with_flags(loc.key, flags) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for value in key.enum_values() {
        let Ok((name, val)) = value else { continue };
        if name.is_empty() {
            continue;
        }
        let command = val.to_string();
        if command.trim().is_empty() {
            continue;
        }
        let enabled = !read_approved_disabled(loc.hive, loc.approved_key, &name, loc.view_32);
        items.push(StartupItem {
            name,
            command,
            source: loc.source.to_string(),
            enabled,
        });
    }
    items.sort_by_key(|i| (i.name.to_ascii_lowercase(), i.source.clone()));
    items
}

/// Lists every file in a Startup folder as a startup item.
pub fn list_startup_folder(folder: &PathBuf, source: &str) -> Vec<StartupItem> {
    let Ok(read) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut items: Vec<StartupItem> = read
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("desktop.ini") {
                return None;
            }
            Some(StartupItem {
                name,
                command: e.path().display().to_string(),
                source: source.to_string(),
                enabled: true,
            })
        })
        .collect();
    items.sort_by_key(|i| i.name.to_ascii_lowercase());
    items
}

/// Full startup inventory: registry Run/RunOnce keys + per-user and all-users Startup folders.
pub fn list_startup_items() -> Vec<StartupItem> {
    let mut items = Vec::new();
    for loc in RUN_LOCATIONS {
        items.extend(read_run_key(loc));
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let folder = PathBuf::from(appdata)
            .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
        items.extend(list_startup_folder(&folder, "Startup folder (user)"));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        let folder = PathBuf::from(program_data)
            .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup");
        items.extend(list_startup_folder(&folder, "Startup folder (all users)"));
    }
    items.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.source.cmp(&b.source))
    });
    items
}

pub fn format_table(items: &[StartupItem]) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{:<8} {:<26} {:<22} {}\n",
        "ENABLED", "NAME", "SOURCE", "COMMAND"
    ));
    for i in items {
        out.push_str(&format!(
            "{:<8} {:<26} {:<22} {}\n",
            if i.enabled { "yes" } else { "no" },
            truncate(&i.name, 26),
            truncate(&i.source, 22),
            i.command
        ));
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_folder_lists_files_only_and_skips_desktop_ini() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("App.lnk"), "").unwrap();
        fs::write(dir.path().join("desktop.ini"), "").unwrap();
        fs::create_dir(dir.path().join("SubDir")).unwrap();
        let items = list_startup_folder(&dir.path().to_path_buf(), "Startup folder (user)");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "App.lnk");
        assert_eq!(items[0].source, "Startup folder (user)");
        assert!(items[0].enabled);
        assert!(items[0].command.ends_with("App.lnk"));
    }

    #[test]
    fn missing_startup_folder_yields_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        assert!(list_startup_folder(&missing, "x").is_empty());
    }

    #[test]
    fn live_startup_inventory_is_readable() {
        // Reading registry Run keys is read-only and works without elevation.
        let items = list_startup_items();
        // On a fresh Windows install HKLM Run has at least SecurityHealth (or similar), but
        // never assert non-empty - some machines legitimately have nothing.
        for i in &items {
            assert!(!i.name.is_empty());
            assert!(!i.command.is_empty());
            assert!(!i.source.is_empty());
        }
        // Sorted case-insensitively by name.
        let names: Vec<String> = items.iter().map(|i| i.name.to_ascii_lowercase()).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
    }
}
