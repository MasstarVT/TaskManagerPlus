//! Known-problem driver list: bundled JSON, an editable copy in the settings
//! directory, and file-name/version matching against installed driver files.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::Path;

pub const BUNDLED_DRIVERS_JSON: &str = include_str!("../resources/known-problem-drivers.json");

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownProblemDriver {
    pub file_name: String,
    pub min_version: Option<String>,
    pub max_version: Option<String>,
    pub category: String,
    pub description: String,
    pub evidence_url: Option<String>,
}

#[derive(Deserialize)]
struct DriverFile {
    drivers: Vec<KnownProblemDriver>,
}

#[derive(Clone, Debug)]
pub struct KnownProblemDrivers {
    entries: Vec<KnownProblemDriver>,
    pub source: String,
}

fn parse_file(text: &str) -> Option<Vec<KnownProblemDriver>> {
    let parsed: DriverFile = serde_json::from_str(text).ok()?;
    Some(
        parsed
            .drivers
            .into_iter()
            .filter(|d| !d.file_name.trim().is_empty())
            .collect(),
    )
}

/// Writes the bundled list to `path` when the file is missing, so the user can edit it.
pub fn seed_if_missing(path: &Path) -> io::Result<()> {
    if path.is_file() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, BUNDLED_DRIVERS_JSON)
}

/// Compares dotted numeric versions (`1.2.3.4`); non-numeric parts count as 0.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parse = |s: &str| -> Vec<u64> {
        s.split('.')
            .map(|p| p.trim().parse::<u64>().unwrap_or(0))
            .collect()
    };
    let (pa, pb) = (parse(a), parse(b));
    let len = pa.len().max(pb.len());
    for i in 0..len {
        let x = pa.get(i).copied().unwrap_or(0);
        let y = pb.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    Ordering::Equal
}

impl KnownProblemDrivers {
    /// Loads the editable copy when it exists and parses; otherwise falls back to the
    /// bundled list (a corrupt override file degrades to the bundled list).
    pub fn load(override_path: Option<&Path>) -> Self {
        if let Some(path) = override_path {
            if path.is_file() {
                if let Ok(text) = fs::read_to_string(path) {
                    if let Some(entries) = parse_file(&text) {
                        return Self {
                            entries,
                            source: "settings copy".to_string(),
                        };
                    }
                }
            }
        }
        Self {
            entries: parse_file(BUNDLED_DRIVERS_JSON).unwrap_or_default(),
            source: "bundled list".to_string(),
        }
    }

    pub fn entries(&self) -> &[KnownProblemDriver] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds an entry whose file name matches (case-insensitive) and whose inclusive
    /// min/max version bounds allow `version`. An unknown version cannot rule out a
    /// match, so the name still flags it and the UI shows the version as unknown.
    pub fn match_file(
        &self,
        file_name: &str,
        version: Option<&str>,
    ) -> Option<&KnownProblemDriver> {
        self.entries.iter().find(|entry| {
            if !entry.file_name.eq_ignore_ascii_case(file_name) {
                return false;
            }
            let Some(version) = version else {
                return true;
            };
            let above_min = entry
                .min_version
                .as_deref()
                .is_none_or(|min| compare_versions(version, min) != Ordering::Less);
            let below_max = entry
                .max_version
                .as_deref()
                .is_none_or(|max| compare_versions(version, max) != Ordering::Greater);
            above_min && below_max
        })
    }
}

impl KnownProblemDriver {
    /// Human-readable inclusive version bounds, when the entry has any.
    pub fn version_bounds_text(&self) -> Option<String> {
        match (&self.min_version, &self.max_version) {
            (Some(min), Some(max)) => Some(format!("{min} - {max}")),
            (Some(min), None) => Some(format!("min {min}")),
            (None, Some(max)) => Some(format!("up to {max}")),
            (None, None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_list_loads_entries() {
        let known = KnownProblemDrivers::load(None);
        assert!(known.len() >= 10);
        assert!(known.match_file("gdrv.sys", None).is_some());
        assert!(known.match_file("GDRV.SYS", None).is_some());
        assert!(known.match_file("definitely-not-a-driver.sys", None).is_none());
    }

    #[test]
    fn version_bounds_are_inclusive() {
        let known = KnownProblemDrivers::load(None);
        assert!(known.match_file("netwtw06.sys", Some("22.70.0.0")).is_some());
        assert!(known.match_file("netwtw06.sys", Some("21.1.0.0")).is_some());
        assert!(known.match_file("netwtw06.sys", Some("22.71.0.0")).is_none());
        assert!(known.match_file("netwtw04.sys", Some("20.70.0.0")).is_some());
        assert!(known.match_file("netwtw04.sys", Some("20.70.0.1")).is_none());
        // Unknown version still flags the filename.
        assert!(known.match_file("netwtw06.sys", None).is_some());
    }

    #[test]
    fn version_comparison_pads_short_versions() {
        assert_eq!(compare_versions("1.2", "1.2.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.2.1", "1.2.0.9"), Ordering::Greater);
        assert_eq!(compare_versions("10.0", "9.9.9.9"), Ordering::Greater);
    }

    #[test]
    fn seed_and_corrupt_override_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known-problem-drivers.json");
        seed_if_missing(&path).unwrap();
        assert!(path.is_file());
        let seeded = KnownProblemDrivers::load(Some(&path));
        assert_eq!(seeded.source, "settings copy");
        assert_eq!(seeded.len(), KnownProblemDrivers::load(None).len());

        fs::write(
            &path,
            r#"{"drivers":[{"fileName":"custom.sys","minVersion":null,"maxVersion":null,
                "category":"test","description":"test driver","evidenceUrl":null}]}"#,
        )
        .unwrap();
        let custom = KnownProblemDrivers::load(Some(&path));
        assert_eq!(custom.len(), 1);
        assert!(custom.match_file("custom.sys", Some("1.0")).is_some());

        fs::write(&path, "{ broken").unwrap();
        let fallback = KnownProblemDrivers::load(Some(&path));
        assert_eq!(fallback.source, "bundled list");
        assert!(fallback.match_file("gdrv.sys", None).is_some());
    }
}
