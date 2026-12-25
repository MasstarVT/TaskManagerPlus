//! Data shapes for the rules engine: rules, conditions, overrides, suppressions and findings.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Deserializes a field that may be missing, null, or present; missing/null become T::default.
pub fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn de_string_or_default<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn default_confidence() -> i64 {
    100
}

fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

/// Four-level severity a rule carries (or a per-rule override), ordered Info < Low < Medium < High.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum RuleSeverity {
    Info,
    Low,
    #[default]
    Medium,
    High,
}

impl RuleSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "Info",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "info" => Some(Self::Info),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub fn bump_one_level(self) -> Self {
        match self {
            Self::Info => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::High,
        }
    }
}

impl Serialize for RuleSeverity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RuleSeverity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match &value {
            Value::String(s) => RuleSeverity::parse(s)
                .ok_or_else(|| serde::de::Error::custom(format!("unknown severity '{s}'"))),
            Value::Number(n) => match n.as_i64() {
                Some(0) => Ok(RuleSeverity::Info),
                Some(1) => Ok(RuleSeverity::Low),
                Some(2) => Ok(RuleSeverity::Medium),
                Some(3) => Ok(RuleSeverity::High),
                _ => Err(serde::de::Error::custom("severity number out of range")),
            },
            _ => Err(serde::de::Error::custom("invalid severity value")),
        }
    }
}

/// How a fired alert should be delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AlertChannel {
    #[default]
    Toast,
    TrayBalloon,
    SilentLogOnly,
}

impl AlertChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Toast => "Toast",
            Self::TrayBalloon => "TrayBalloon",
            Self::SilentLogOnly => "SilentLogOnly",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "toast" => Some(Self::Toast),
            "trayballoon" => Some(Self::TrayBalloon),
            "silentlogonly" => Some(Self::SilentLogOnly),
            _ => None,
        }
    }
}

impl Serialize for AlertChannel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AlertChannel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match &value {
            Value::String(s) => {
                AlertChannel::parse(s).ok_or_else(|| serde::de::Error::custom(format!("unknown channel '{s}'")))
            }
            Value::Number(n) => match n.as_i64() {
                Some(0) => Ok(AlertChannel::Toast),
                Some(1) => Ok(AlertChannel::TrayBalloon),
                Some(2) => Ok(AlertChannel::SilentLogOnly),
                _ => Err(serde::de::Error::custom("channel number out of range")),
            },
            _ => Err(serde::de::Error::custom("invalid channel value")),
        }
    }
}

/// One node of a rule's condition tree: either a leaf (metric/op/value, or an
/// aggregate-over-history leaf) or a combinator (all/any/not).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RuleCondition {
    #[serde(default, alias = "metric")]
    pub metric: Option<String>,
    #[serde(default, alias = "op")]
    pub op: Option<String>,
    #[serde(default, alias = "value")]
    pub value: Option<Value>,
    #[serde(default, alias = "all")]
    pub all: Option<Vec<Option<RuleCondition>>>,
    #[serde(default, alias = "any")]
    pub any: Option<Vec<Option<RuleCondition>>>,
    #[serde(default, alias = "not")]
    pub not: Option<Box<RuleCondition>>,
    #[serde(default, alias = "aggregate")]
    pub aggregate: Option<String>,
    #[serde(default, alias = "overSeconds")]
    pub over_seconds: Option<i64>,
    #[serde(default, alias = "aggregateThreshold")]
    pub aggregate_threshold: Option<f64>,
}

impl RuleCondition {
    pub fn leaf(metric: &str, op: &str, value: Value) -> Self {
        Self {
            metric: Some(metric.to_string()),
            op: Some(op.to_string()),
            value: Some(value),
            ..Default::default()
        }
    }

    pub fn exists(metric: &str) -> Self {
        Self {
            metric: Some(metric.to_string()),
            op: Some("exists".to_string()),
            ..Default::default()
        }
    }

    pub fn all(children: Vec<RuleCondition>) -> Self {
        Self {
            all: Some(children.into_iter().map(Some).collect()),
            ..Default::default()
        }
    }

    pub fn any(children: Vec<RuleCondition>) -> Self {
        Self {
            any: Some(children.into_iter().map(Some).collect()),
            ..Default::default()
        }
    }

    pub fn negate(child: RuleCondition) -> Self {
        Self {
            not: Some(Box::new(child)),
            ..Default::default()
        }
    }
}

/// One rule definition loaded from a JSON rule pack.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Rule {
    #[serde(default, alias = "id", deserialize_with = "de_string_or_default")]
    pub id: String,
    #[serde(default, alias = "title", deserialize_with = "de_string_or_default")]
    pub title: String,
    #[serde(default, alias = "body", deserialize_with = "de_string_or_default")]
    pub body: String,
    #[serde(default, alias = "severity")]
    pub severity: RuleSeverity,
    #[serde(default = "default_confidence", alias = "confidence")]
    pub confidence: i64,
    #[serde(default, alias = "category", deserialize_with = "de_string_or_default")]
    pub category: String,
    #[serde(default, alias = "docsUrl")]
    pub docs_url: Option<String>,
    #[serde(default, alias = "condition", deserialize_with = "null_default")]
    pub condition: RuleCondition,
    #[serde(default, alias = "groupKey")]
    pub group_key: Option<String>,
    #[serde(default, alias = "counterEvidence")]
    pub counter_evidence: Option<String>,
    #[serde(default, alias = "impactTemplate")]
    pub impact_template: Option<String>,
    #[serde(default, alias = "sustainedForSeconds")]
    pub sustained_for_seconds: Option<i64>,
    #[serde(default, alias = "importedFromFile")]
    pub imported_from_file: bool,
    #[serde(default, alias = "importSourceFileName")]
    pub import_source_file_name: Option<String>,
    #[serde(default, alias = "plainEnglishBody")]
    pub plain_english_body: Option<String>,
    #[serde(default, alias = "explainerId")]
    pub explainer_id: Option<String>,
    #[serde(default, alias = "alertChannel")]
    pub alert_channel: AlertChannel,
    #[serde(default, alias = "escalateAfterRepeats")]
    pub escalate_after_repeats: Option<i64>,
    #[serde(default, alias = "escalateWindowSeconds")]
    pub escalate_window_seconds: Option<i64>,
    #[serde(default, alias = "actionIds")]
    pub action_ids: Option<Vec<String>>,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            body: String::new(),
            severity: RuleSeverity::Medium,
            confidence: 100,
            category: String::new(),
            docs_url: None,
            condition: RuleCondition::default(),
            group_key: None,
            counter_evidence: None,
            impact_template: None,
            sustained_for_seconds: None,
            imported_from_file: false,
            import_source_file_name: None,
            plain_english_body: None,
            explainer_id: None,
            alert_channel: AlertChannel::Toast,
            escalate_after_repeats: None,
            escalate_window_seconds: None,
            action_ids: None,
        }
    }
}

/// On-disk JSON shape of one file under the Rules directory.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RulePackFile {
    #[serde(default, alias = "packName", deserialize_with = "de_string_or_default")]
    pub pack_name: String,
    #[serde(
        default,
        alias = "rules",
        deserialize_with = "null_default"
    )]
    pub rules: Vec<Option<Rule>>,
}

/// One rule's enable/disable + severity override (rules-overrides.json).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RuleOverride {
    #[serde(default, alias = "enabled")]
    pub enabled: Option<bool>,
    #[serde(default, alias = "severityOverride")]
    pub severity_override: Option<RuleSeverity>,
}

/// One snooze/ignore record (suppressions.json).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RuleSuppression {
    #[serde(default, alias = "ruleId", deserialize_with = "de_string_or_default")]
    pub rule_id: String,
    #[serde(default, alias = "reason", deserialize_with = "de_string_or_default")]
    pub reason: String,
    #[serde(default = "now_utc", alias = "createdUtc")]
    pub created_utc: DateTime<Utc>,
    #[serde(default, alias = "expiresUtc")]
    pub expires_utc: Option<DateTime<Utc>>,
}

/// Runtime wrapper around a loaded rule (derived state, never serialized back).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct LoadedRule {
    pub rule: Rule,
    pub source_file: String,
    pub is_built_in: bool,
    pub is_user_override: bool,
    pub enabled: bool,
    pub effective_severity: RuleSeverity,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RuleValidationResult {
    pub file_name: String,
    pub is_valid: bool,
    pub rule_count: usize,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RulePreviewResult {
    pub rule: LoadedRule,
    pub would_fire: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ConditionReading {
    pub metric: String,
    pub op: String,
    pub actual_value_text: String,
    pub threshold_text: String,
    pub was_unavailable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EvidenceItem {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CouldNotEvaluateInfo {
    pub rule_id: String,
    pub title: String,
    pub unavailable_metrics: Vec<String>,
}

/// The one finding shape rendered everywhere (Health Check, reports, evidence bundles).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct HealthIssue {
    pub message: String,
    pub is_critical: bool,
    pub rule_id: Option<String>,
    pub title: Option<String>,
    pub severity: RuleSeverity,
    pub confidence: i64,
    pub category: Option<String>,
    pub docs_url: Option<String>,
    pub group_key: Option<String>,
    pub plain_english_message: Option<String>,
    pub explainer_id: Option<String>,
    pub condition_readings: Vec<ConditionReading>,
    pub evidence: Vec<EvidenceItem>,
    pub counter_evidence: Option<String>,
    pub impact_text: Option<String>,
    pub action_ids: Option<Vec<String>>,
}

impl HealthIssue {
    pub fn confidence_word(&self) -> &'static str {
        match self.confidence {
            c if c >= 80 => "likely",
            c if c >= 50 => "possible",
            _ => "uncertain",
        }
    }

    pub fn has_fix_action(&self) -> bool {
        self.action_ids.as_ref().is_some_and(|a| !a.is_empty())
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RuleEvaluationResult {
    pub findings: Vec<HealthIssue>,
    pub suppressed: Vec<HealthIssue>,
    pub could_not_check: Vec<CouldNotEvaluateInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn severity_parses_case_insensitively_and_from_ints() {
        assert_eq!(serde_json::from_value::<RuleSeverity>(json!("high")).unwrap(), RuleSeverity::High);
        assert_eq!(serde_json::from_value::<RuleSeverity>(json!("Medium")).unwrap(), RuleSeverity::Medium);
        assert_eq!(serde_json::from_value::<RuleSeverity>(json!("INFO")).unwrap(), RuleSeverity::Info);
        assert_eq!(serde_json::from_value::<RuleSeverity>(json!(1)).unwrap(), RuleSeverity::Low);
        assert!(serde_json::from_value::<RuleSeverity>(json!("Bogus")).is_err());
        assert_eq!(serde_json::to_string(&RuleSeverity::High).unwrap(), "\"High\"");
        assert_eq!(RuleSeverity::Medium.bump_one_level(), RuleSeverity::High);
        assert_eq!(RuleSeverity::High.bump_one_level(), RuleSeverity::High);
    }

    #[test]
    fn alert_channel_roundtrips() {
        assert_eq!(
            serde_json::from_value::<AlertChannel>(json!("silentLogOnly")).unwrap(),
            AlertChannel::SilentLogOnly
        );
        assert_eq!(serde_json::to_string(&AlertChannel::TrayBalloon).unwrap(), "\"TrayBalloon\"");
    }

    #[test]
    fn rule_defaults_when_fields_missing_or_null() {
        let rule: Rule = serde_json::from_value(json!({
            "Id": "x",
            "Title": null,
            "Severity": "High",
            "Condition": null
        }))
        .unwrap();
        assert_eq!(rule.id, "x");
        assert_eq!(rule.title, "");
        assert_eq!(rule.severity, RuleSeverity::High);
        assert_eq!(rule.confidence, 100);
        assert_eq!(rule.category, "");
        assert_eq!(rule.alert_channel, AlertChannel::Toast);
        assert!(rule.condition.metric.is_none());
    }

    #[test]
    fn condition_deserializes_all_shapes() {
        let cond: RuleCondition = serde_json::from_value(json!({
            "All": [
                { "Metric": "a.b", "Op": "gte", "Value": 90 },
                null,
                { "Any": [ { "Metric": "c", "Op": "exists" }, { "Not": { "Metric": "d", "Op": "eq", "Value": true } } ] }
            ]
        }))
        .unwrap();
        assert_eq!(cond.all.as_ref().unwrap().len(), 3);
        assert!(cond.all.as_ref().unwrap()[1].is_none());
        let any = cond.all.as_ref().unwrap()[2].as_ref().unwrap();
        assert_eq!(any.any.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn pack_with_null_rules_list_is_empty() {
        let pack: RulePackFile = serde_json::from_value(json!({"PackName":"p","Rules":null})).unwrap();
        assert!(pack.rules.is_empty());
        assert_eq!(pack.pack_name, "p");
    }

    #[test]
    fn health_issue_confidence_words_and_fix_flag() {
        let mut issue = HealthIssue {
            message: "m".into(),
            is_critical: false,
            rule_id: None,
            title: None,
            severity: RuleSeverity::Medium,
            confidence: 80,
            category: None,
            docs_url: None,
            group_key: None,
            plain_english_message: None,
            explainer_id: None,
            condition_readings: vec![],
            evidence: vec![],
            counter_evidence: None,
            impact_text: None,
            action_ids: None,
        };
        assert_eq!(issue.confidence_word(), "likely");
        issue.confidence = 50;
        assert_eq!(issue.confidence_word(), "possible");
        issue.confidence = 49;
        assert_eq!(issue.confidence_word(), "uncertain");
        assert!(!issue.has_fix_action());
        issue.action_ids = Some(vec!["a".into()]);
        assert!(issue.has_fix_action());
        issue.action_ids = Some(vec![]);
        assert!(!issue.has_fix_action());
    }
}
