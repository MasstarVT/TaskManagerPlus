//! Known-bad Event ID knowledge base (port of Services/EventKnowledgeBaseService.cs).
//!
//! Bundled read-only EventKnowledgeBase.json (embedded at compile time) merged with a
//! user-editable event-kb-overrides.json from the settings directory (an override entry
//! replaces on collision, otherwise adds). Both layers degrade gracefully.

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const BUNDLED_JSON: &str = include_str!("../resources/EventKnowledgeBase.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum EventKbSeverity {
    Verbose = 0,
    Information = 1,
    Warning = 2,
    Error = 3,
    Critical = 4,
}

impl EventKbSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verbose => "Verbose",
            Self::Information => "Information",
            Self::Warning => "Warning",
            Self::Error => "Error",
            Self::Critical => "Critical",
        }
    }

    fn parse(value: Option<&Value>, default: Self) -> Self {
        match value {
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "verbose" => Self::Verbose,
                "information" => Self::Information,
                "warning" => Self::Warning,
                "error" => Self::Error,
                "critical" => Self::Critical,
                _ => default,
            },
            Some(Value::Number(n)) => match n.as_i64() {
                Some(0) => Self::Verbose,
                Some(1) => Self::Information,
                Some(2) => Self::Warning,
                Some(3) => Self::Error,
                Some(4) => Self::Critical,
                _ => default,
            },
            _ => default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EventKbConfidence {
    Low,
    Medium,
    High,
}

impl EventKbConfidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }

    fn parse(value: Option<&Value>, default: Self) -> Self {
        match value {
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "low" => Self::Low,
                "medium" => Self::Medium,
                "high" => Self::High,
                _ => default,
            },
            Some(Value::Number(n)) => match n.as_i64() {
                Some(0) => Self::Low,
                Some(1) => Self::Medium,
                Some(2) => Self::High,
                _ => default,
            },
            _ => default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EventKbActionKind {
    None,
    RestartService,
}

impl EventKbActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::RestartService => "RestartService",
        }
    }

    fn parse(value: Option<&Value>) -> Self {
        match value {
            Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("RestartService") => {
                Self::RestartService
            }
            Some(Value::Number(n)) if n.as_i64() == Some(1) => Self::RestartService,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EventKbEntry {
    pub provider: String,
    pub event_id: i64,
    pub meaning: String,
    pub likely_causes: Vec<String>,
    pub severity_rank: EventKbSeverity,
    pub next_step: String,
    pub confidence: EventKbConfidence,
    pub is_benign: bool,
    pub action_kind: EventKbActionKind,
}

pub fn make_key(provider: &str, event_id: i64) -> String {
    format!("{provider}|{event_id}")
}

fn get_ci<'a>(obj: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a Value> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

fn get_string(obj: &serde_json::Map<String, Value>, name: &str) -> Option<String> {
    get_ci(obj, name).and_then(|v| v.as_str()).map(str::to_string)
}

fn parse_entries(value: &Value) -> Vec<EventKbEntry> {
    let array = match value {
        Value::Array(entries) => entries.clone(),
        Value::Object(obj) => match get_ci(obj, "Entries").or_else(|| get_ci(obj, "entries")) {
            Some(Value::Array(entries)) => entries.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };

    let mut out = Vec::new();
    for item in &array {
        let Value::Object(obj) = item else { continue };
        // Sanitize: entries with no Provider are dropped; null text/lists replaced.
        let Some(provider) = get_string(obj, "Provider").filter(|p| !p.trim().is_empty()) else {
            continue;
        };
        let event_id = get_ci(obj, "EventId")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let causes = get_ci(obj, "LikelyCauses")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c.as_str())
                    .filter(|c| !c.trim().is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        out.push(EventKbEntry {
            provider,
            event_id,
            meaning: get_string(obj, "Meaning").unwrap_or_default(),
            likely_causes: causes,
            severity_rank: EventKbSeverity::parse(
                get_ci(obj, "SeverityRank"),
                EventKbSeverity::Warning,
            ),
            next_step: get_string(obj, "NextStep").unwrap_or_default(),
            confidence: EventKbConfidence::parse(
                get_ci(obj, "Confidence"),
                EventKbConfidence::Medium,
            ),
            is_benign: get_ci(obj, "IsBenign")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            action_kind: EventKbActionKind::parse(get_ci(obj, "ActionKind")),
        });
    }
    out
}

#[derive(Clone, Debug)]
pub struct EventKnowledgeBase {
    entries: HashMap<String, EventKbEntry>,
    pub bundled_entry_count: usize,
    pub override_entry_count: usize,
    pub overrides_load_error: Option<String>,
}

impl EventKnowledgeBase {
    /// Loads the bundled resource plus an optional overrides file (if the file exists but is
    /// malformed, the error is recorded and the bundled entries still load).
    pub fn load(overrides_path: Option<&Path>) -> Self {
        let bundled = serde_json::from_str::<Value>(BUNDLED_JSON)
            .map(|v| parse_entries(&v))
            .unwrap_or_default();

        let mut entries = HashMap::new();
        for entry in bundled {
            entries.insert(
                make_key(&entry.provider, entry.event_id).to_ascii_lowercase(),
                entry,
            );
        }
        let bundled_entry_count = entries.len();
        let mut override_entry_count = 0;
        let mut overrides_load_error = None;

        if let Some(path) = overrides_path {
            if path.is_file() {
                match fs::read_to_string(path)
                    .map_err(|e| e.to_string())
                    .and_then(|text| {
                        serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())
                    }) {
                    Ok(value) => {
                        let overrides = parse_entries(&value);
                        override_entry_count = overrides.len();
                        for entry in overrides {
                            entries.insert(
                                make_key(&entry.provider, entry.event_id).to_ascii_lowercase(),
                                entry,
                            );
                        }
                    }
                    Err(e) => overrides_load_error = Some(e),
                }
            }
        }

        Self {
            entries,
            bundled_entry_count,
            override_entry_count,
            overrides_load_error,
        }
    }

    pub fn lookup(&self, provider: Option<&str>, event_id: i64) -> Option<&EventKbEntry> {
        let provider = provider.filter(|p| !p.is_empty())?;
        self.entries
            .get(&make_key(provider, event_id).to_ascii_lowercase())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every entry flagged as serious: not benign and ranked Error or Critical.
    pub fn serious_flagged_ids(&self) -> Vec<(String, i64)> {
        let mut ids: Vec<(String, i64)> = self
            .entries
            .values()
            .filter(|e| {
                !e.is_benign
                    && matches!(
                        e.severity_rank,
                        EventKbSeverity::Error | EventKbSeverity::Critical
                    )
            })
            .map(|e| (e.provider.clone(), e.event_id))
            .collect();
        ids.sort();
        ids
    }
}

/// Maps Windows EventRecord.Level (1=Critical..5=Verbose, 0/other=Information) onto the KB scale.
pub fn fallback_severity(level_value: i64) -> EventKbSeverity {
    match level_value {
        1 => EventKbSeverity::Critical,
        2 => EventKbSeverity::Error,
        3 => EventKbSeverity::Warning,
        5 => EventKbSeverity::Verbose,
        _ => EventKbSeverity::Information,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_kb_loads_entries() {
        let kb = EventKnowledgeBase::load(None);
        assert!(kb.len() > 20, "expected bundled entries, got {}", kb.len());
        assert_eq!(kb.override_entry_count, 0);
        assert!(kb.overrides_load_error.is_none());
    }

    #[test]
    fn lookup_is_case_insensitive_on_provider_and_rejects_empty() {
        let kb = EventKnowledgeBase::load(None);
        let some = kb
            .entries
            .values()
            .next()
            .expect("bundled KB has entries")
            .clone();
        assert!(kb.lookup(Some(&some.provider.to_uppercase()), some.event_id).is_some());
        assert!(kb.lookup(Some(&some.provider), some.event_id).is_some());
        assert!(kb.lookup(None, some.event_id).is_none());
        assert!(kb.lookup(Some(""), some.event_id).is_none());
        assert!(kb.lookup(Some(&some.provider), some.event_id + 999_999).is_none());
    }

    #[test]
    fn overrides_replace_and_add_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("event-kb-overrides.json");
        fs::write(
            &path,
            r#"{
                "Entries": [
                    {"Provider": "Custom-Source", "EventId": 42, "Meaning": "custom meaning",
                     "LikelyCauses": ["a", "", null, "b"], "SeverityRank": "Critical",
                     "Confidence": "High", "IsBenign": false, "ActionKind": "RestartService"},
                    {"Provider": "", "EventId": 1, "Meaning": "dropped"},
                    null
                ]
            }"#,
        )
        .unwrap();
        let kb = EventKnowledgeBase::load(Some(&path));
        assert_eq!(kb.override_entry_count, 1);
        let entry = kb.lookup(Some("custom-source"), 42).unwrap();
        assert_eq!(entry.meaning, "custom meaning");
        assert_eq!(entry.likely_causes, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(entry.severity_rank, EventKbSeverity::Critical);
        assert_eq!(entry.confidence, EventKbConfidence::High);
        assert_eq!(entry.action_kind, EventKbActionKind::RestartService);
    }

    #[test]
    fn overrides_accept_bare_array_shape() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("event-kb-overrides.json");
        fs::write(
            &path,
            r#"[{"Provider":"Bare","EventId":7,"Meaning":"m","SeverityRank":3,"Confidence":2}]"#,
        )
        .unwrap();
        let kb = EventKnowledgeBase::load(Some(&path));
        let e = kb.lookup(Some("Bare"), 7).unwrap();
        assert_eq!(e.severity_rank, EventKbSeverity::Error);
        assert_eq!(e.confidence, EventKbConfidence::High);
    }

    #[test]
    fn corrupt_overrides_degrade_with_error_but_keep_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("event-kb-overrides.json");
        fs::write(&path, "{ broken").unwrap();
        let kb = EventKnowledgeBase::load(Some(&path));
        assert!(kb.overrides_load_error.is_some());
        assert_eq!(kb.len(), kb.bundled_entry_count);
        assert!(kb.bundled_entry_count > 0);
    }

    #[test]
    fn fallback_severity_matches_levels() {
        assert_eq!(fallback_severity(1), EventKbSeverity::Critical);
        assert_eq!(fallback_severity(2), EventKbSeverity::Error);
        assert_eq!(fallback_severity(3), EventKbSeverity::Warning);
        assert_eq!(fallback_severity(4), EventKbSeverity::Information);
        assert_eq!(fallback_severity(5), EventKbSeverity::Verbose);
        assert_eq!(fallback_severity(0), EventKbSeverity::Information);
    }

    #[test]
    fn serious_flagged_ids_exclude_benign_and_non_errors() {
        let kb = EventKnowledgeBase::load(None);
        let serious = kb.serious_flagged_ids();
        assert!(!serious.is_empty());
        for (provider, id) in &serious {
            let e = kb.lookup(Some(provider), *id).unwrap();
            assert!(!e.is_benign);
            assert!(matches!(
                e.severity_rank,
                EventKbSeverity::Error | EventKbSeverity::Critical
            ));
        }
    }
}
