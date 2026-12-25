//! The Health Check rules engine: pack loading, condition evaluation, overrides,
//! suppressions and finding generation.

use crate::formatting::format_one_decimal;
use crate::rules::model::*;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BUILT_IN_PACK_JSON: &str = include_str!("../../resources/built-in-pack.json");
pub const BUILT_IN_PACK_VERSION: i64 = 2;
pub const BUILT_IN_PACK_FILE_NAME: &str = "built-in-pack.json";
pub const USER_OVERRIDES_FILE_NAME: &str = "user-overrides.json";
pub const HISTORY_CAPACITY: usize = 60;

const KNOWN_OPS: [&str; 7] = ["eq", "ne", "lt", "lte", "gt", "gte", "exists"];

const KNOWN_METRIC_KEYS: &[&str] = &[
    "cpu.percent",
    "cpu.clockGhz",
    "mem.percent",
    "mem.availablePercent",
    "mem.pageFilePercent",
    "mem.hardFaultsPerSec",
    "mem.committedGb",
    "disk.percent",
    "disk.maxPercentUsed",
    "disk.maxPercentUsedLabel",
    "disk.anyDirty",
    "disk.dirtyLabel",
    "disk.anyHealthWarning",
    "disk.healthWarningLabel",
    "disk.healthWarningText",
    "network.hasErrors",
    "network.receiveBps",
    "network.sendBps",
    "thermal.cpuPackageC",
    "thermal.deadFanDetected",
    "services.failedCount",
    "system.rebootPending",
    "system.outdatedDriverCount",
    "system.multipleAvActive",
    "process.defenderCpuPercent",
    "process.defenderRunning",
    // history-only keys an Aggregate leaf can read from health-history.jsonl
    "disk.queueLength",
    "disk.latencyMs",
];

fn is_known_metric(metric: &str) -> bool {
    let lower = metric.to_ascii_lowercase();
    KNOWN_METRIC_KEYS.iter().any(|k| k.eq_ignore_ascii_case(&lower))
        || lower.starts_with("disk.")
        || lower.starts_with("finding.")
}

/// Case-insensitive named metric bag the rule conditions read by key.
#[derive(Clone, Debug, Default)]
pub struct MetricBag {
    map: HashMap<String, (String, Value)>,
}

impl MetricBag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: &str, value: impl Into<Value>) {
        self.map
            .insert(key.to_ascii_lowercase(), (key.to_string(), value.into()));
    }

    pub fn insert_value(&mut self, key: &str, value: Value) {
        self.insert(key, value);
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.map.get(&key.to_ascii_lowercase()).map(|(_, v)| v)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.map.contains_key(&key.to_ascii_lowercase())
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Iterates `(stored key casing, value)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.map.values().map(|(k, v)| (k.as_str(), v))
    }

    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        let mut entries: Vec<_> = self.map.values().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (k, v) in entries {
            obj.insert(k.clone(), v.clone());
        }
        Value::Object(obj)
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let Value::Object(obj) = value else {
            return None;
        };
        let mut bag = Self::new();
        for (k, v) in obj {
            bag.insert_value(k, v.clone());
        }
        Some(bag)
    }
}

/// Rolling history buffers used by sustained-condition rules.
#[derive(Clone, Debug)]
pub struct HistorySnapshot {
    pub cpu: Vec<f64>,
    pub ram: Vec<f64>,
    pub disk: Vec<f64>,
    pub poll_interval_seconds: f64,
}

impl Default for HistorySnapshot {
    fn default() -> Self {
        Self {
            cpu: Vec::new(),
            ram: Vec::new(),
            disk: Vec::new(),
            poll_interval_seconds: 1.0,
        }
    }
}

pub type AggregateFn = Arc<dyn Fn(&str, &str, i64, Option<f64>) -> Option<f64> + Send + Sync>;

// ---------------------------------------------------------------------------------------------
// Condition validation / summary
// ---------------------------------------------------------------------------------------------

/// Validates a condition tree, returning the first problem found.
pub fn validate_condition(cond: Option<&RuleCondition>) -> Option<String> {
    let Some(cond) = cond else {
        return Some("missing condition".to_string());
    };
    if let Some(all) = &cond.all {
        if all.is_empty() {
            return Some("'all' has no child conditions".to_string());
        }
        for c in all {
            if let Some(e) = validate_condition(c.as_ref()) {
                return Some(e);
            }
        }
        return None;
    }
    if let Some(any) = &cond.any {
        if any.is_empty() {
            return Some("'any' has no child conditions".to_string());
        }
        for c in any {
            if let Some(e) = validate_condition(c.as_ref()) {
                return Some(e);
            }
        }
        return None;
    }
    if let Some(not) = &cond.not {
        return validate_condition(Some(not));
    }
    let metric = cond.metric.as_deref().unwrap_or("");
    let op = cond.op.as_deref().unwrap_or("");
    if metric.trim().is_empty() || op.trim().is_empty() {
        return Some("leaf condition is missing metric/op".to_string());
    }
    if !KNOWN_OPS.iter().any(|k| k.eq_ignore_ascii_case(op.trim())) {
        return Some(format!("unknown operator '{}'", op));
    }
    None
}

pub fn find_unknown_metrics(cond: &RuleCondition) -> Vec<String> {
    let mut out = Vec::new();
    collect_unknown_metrics(cond, &mut out);
    out
}

fn collect_unknown_metrics(cond: &RuleCondition, out: &mut Vec<String>) {
    if let Some(m) = cond.metric.as_ref().filter(|m| !m.is_empty()) {
        if !is_known_metric(m) {
            out.push(m.clone());
        }
    }
    if let Some(all) = &cond.all {
        for c in all.iter().flatten() {
            collect_unknown_metrics(c, out);
        }
    }
    if let Some(any) = &cond.any {
        for c in any.iter().flatten() {
            collect_unknown_metrics(c, out);
        }
    }
    if let Some(not) = &cond.not {
        collect_unknown_metrics(not, out);
    }
}

/// Plain-English rendering of a condition tree, e.g. "mem.availablePercent < 10".
pub fn summarize(cond: &RuleCondition) -> String {
    if let Some(all) = &cond.all {
        if !all.is_empty() {
            let parts: Vec<String> = all
                .iter()
                .map(|c| match c {
                    Some(c) => summarize(c),
                    None => "(empty condition)".to_string(),
                })
                .collect();
            return format!("({})", parts.join(" AND "));
        }
    }
    if let Some(any) = &cond.any {
        if !any.is_empty() {
            let parts: Vec<String> = any
                .iter()
                .map(|c| match c {
                    Some(c) => summarize(c),
                    None => "(empty condition)".to_string(),
                })
                .collect();
            return format!("({})", parts.join(" OR "));
        }
    }
    if let Some(not) = &cond.not {
        return format!("NOT {}", summarize(not));
    }
    let metric = cond.metric.as_deref().unwrap_or("");
    if metric.trim().is_empty() {
        return "(empty condition)".to_string();
    }
    let op = cond.op.as_deref().unwrap_or("");
    if op.eq_ignore_ascii_case("exists") {
        return format!("{metric} exists");
    }
    let op_text = match op.trim().to_ascii_lowercase().as_str() {
        "eq" => "==".to_string(),
        "ne" => "!=".to_string(),
        "lt" => "<".to_string(),
        "lte" => "<=".to_string(),
        "gt" => ">".to_string(),
        "gte" => ">=".to_string(),
        _ => cond.op.clone().unwrap_or_else(|| "?".to_string()),
    };
    format!(
        "{metric} {op_text} {}",
        format_value(cond.value.as_ref())
    )
}

// ---------------------------------------------------------------------------------------------
// Value helpers
// ---------------------------------------------------------------------------------------------

/// Formats a number with at most one decimal place, used in findings, readings and templates.
pub fn format_value(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "?".to_string(),
        Some(Value::Number(n)) => format_one_decimal(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Numeric coercion matching RulesEngineService.TryNum.
pub fn try_num(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn to_string_val(value: Option<&Value>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(other) => Some(other.to_string()),
    }
}

fn compare_equals(raw: &Value, value: Option<&Value>) -> bool {
    if let Some(b) = value.and_then(try_num) {
        if let Some(a) = try_num(raw) {
            return (a - b).abs() < 1e-9;
        }
    }
    match (to_string_val(Some(raw)), to_string_val(value)) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
        _ => false,
    }
}

fn evaluate_leaf_op(
    op: &str,
    exists: bool,
    raw: Option<&Value>,
    value: Option<&Value>,
) -> Result<bool, String> {
    if op == "exists" {
        return Ok(exists);
    }
    if !exists {
        return Ok(false);
    }
    let raw = raw.expect("exists checked above");
    match op {
        "eq" => Ok(compare_equals(raw, value)),
        "ne" => Ok(!compare_equals(raw, value)),
        "lt" => Ok(try_num(raw)
            .zip(value.and_then(try_num))
            .is_some_and(|(a, b)| a < b)),
        "lte" => Ok(try_num(raw)
            .zip(value.and_then(try_num))
            .is_some_and(|(a, b)| a <= b)),
        "gt" => Ok(try_num(raw)
            .zip(value.and_then(try_num))
            .is_some_and(|(a, b)| a > b)),
        "gte" => Ok(try_num(raw)
            .zip(value.and_then(try_num))
            .is_some_and(|(a, b)| a >= b)),
        _ => Err(format!("unknown operator '{op}'")),
    }
}

fn evaluate_aggregate_leaf(
    cond: &RuleCondition,
    aggregate_value: Option<f64>,
) -> Result<bool, String> {
    let op = cond.op.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    if op == "exists" {
        return Ok(aggregate_value.is_some());
    }
    let Some(value) = aggregate_value else {
        return Ok(false);
    };
    let expected = cond.value.as_ref().and_then(try_num);
    match op.as_str() {
        "eq" => Ok(expected.is_some_and(|e| (value - e).abs() < 1e-9)),
        "ne" => Ok(!expected.is_some_and(|e| (value - e).abs() < 1e-9)),
        "lt" => Ok(expected.is_some_and(|e| value < e)),
        "lte" => Ok(expected.is_some_and(|e| value <= e)),
        "gt" => Ok(expected.is_some_and(|e| value > e)),
        "gte" => Ok(expected.is_some_and(|e| value >= e)),
        _ => Err(format!("unknown operator '{op}'")),
    }
}

fn aggregate_lookup(
    cond: &RuleCondition,
    aggregate: Option<&AggregateFn>,
) -> Option<f64> {
    let metric = cond.metric.as_deref()?;
    let agg = cond.aggregate.as_deref()?;
    let over_seconds = cond.over_seconds.unwrap_or(86_400);
    let provider = aggregate?;
    provider(metric, agg, over_seconds, cond.aggregate_threshold)
}

// ---------------------------------------------------------------------------------------------
// Condition evaluation
// ---------------------------------------------------------------------------------------------

/// Evaluates a condition tree. Aggregate leaves resolve through `aggregate` (None means the
/// aggregate is unavailable, which degrades to "not exists").
pub fn evaluate_condition(
    cond: &RuleCondition,
    bag: &MetricBag,
    aggregate: Option<&AggregateFn>,
) -> Result<bool, String> {
    if let Some(all) = &cond.all {
        if !all.is_empty() {
            for c in all {
                let ok = match c {
                    Some(c) => evaluate_condition(c, bag, aggregate)?,
                    None => return Err("leaf condition missing metric/op".to_string()),
                };
                if !ok {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
    }
    if let Some(any) = &cond.any {
        if !any.is_empty() {
            for c in any {
                let ok = match c {
                    Some(c) => evaluate_condition(c, bag, aggregate)?,
                    None => return Err("leaf condition missing metric/op".to_string()),
                };
                if ok {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
    }
    if let Some(not) = &cond.not {
        return Ok(!evaluate_condition(not, bag, aggregate)?);
    }

    let metric = cond.metric.as_deref().unwrap_or("");
    let op = cond.op.as_deref().unwrap_or("");
    if metric.trim().is_empty() || op.trim().is_empty() {
        return Err("leaf condition missing metric/op".to_string());
    }

    let op = op.trim().to_ascii_lowercase();
    if cond
        .aggregate
        .as_deref()
        .is_some_and(|a| !a.trim().is_empty())
    {
        let value = aggregate_lookup(cond, aggregate);
        return evaluate_aggregate_leaf(cond, value);
    }

    let raw = bag.get(metric);
    evaluate_leaf_op(&op, raw.is_some(), raw, cond.value.as_ref())
}

/// Same evaluation semantics as [`evaluate_condition`], additionally appending a
/// [`ConditionReading`] for every comparison leaf visited (bare `exists` checks are skipped).
pub fn evaluate_condition_capturing(
    cond: &RuleCondition,
    bag: &MetricBag,
    readings: &mut Vec<ConditionReading>,
    aggregate: Option<&AggregateFn>,
) -> Result<bool, String> {
    if let Some(all) = &cond.all {
        if !all.is_empty() {
            for c in all {
                let ok = match c {
                    Some(c) => evaluate_condition_capturing(c, bag, readings, aggregate)?,
                    None => return Err("leaf condition missing metric/op".to_string()),
                };
                if !ok {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
    }
    if let Some(any) = &cond.any {
        if !any.is_empty() {
            for c in any {
                let ok = match c {
                    Some(c) => evaluate_condition_capturing(c, bag, readings, aggregate)?,
                    None => return Err("leaf condition missing metric/op".to_string()),
                };
                if ok {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
    }
    if let Some(not) = &cond.not {
        return Ok(!evaluate_condition_capturing(not, bag, readings, aggregate)?);
    }

    let metric = cond.metric.as_deref().unwrap_or("");
    let op_raw = cond.op.as_deref().unwrap_or("");
    if metric.trim().is_empty() || op_raw.trim().is_empty() {
        return Err("leaf condition missing metric/op".to_string());
    }
    let op = op_raw.trim().to_ascii_lowercase();

    if cond
        .aggregate
        .as_deref()
        .is_some_and(|a| !a.trim().is_empty())
    {
        let aggregate_value = aggregate_lookup(cond, aggregate);
        let result = evaluate_aggregate_leaf(cond, aggregate_value)?;
        if op != "exists" {
            readings.push(ConditionReading {
                metric: format!(
                    "{} ({})",
                    metric,
                    cond.aggregate.as_deref().unwrap_or("")
                ),
                op,
                actual_value_text: aggregate_value
                    .map(format_one_decimal)
                    .unwrap_or_else(|| "(unavailable)".to_string()),
                threshold_text: format_value(cond.value.as_ref()),
                was_unavailable: aggregate_value.is_none(),
            });
        }
        return Ok(result);
    }

    let raw = bag.get(metric);
    let exists = raw.is_some();
    let result = evaluate_leaf_op(&op, exists, raw, cond.value.as_ref())?;
    if op != "exists" {
        readings.push(ConditionReading {
            metric: metric.to_string(),
            op,
            actual_value_text: if exists {
                format_value(raw)
            } else {
                "(unavailable)".to_string()
            },
            threshold_text: format_value(cond.value.as_ref()),
            was_unavailable: !exists,
        });
    }
    Ok(result)
}

/// Every metric key a condition tree references.
pub fn all_referenced_metrics(cond: &RuleCondition) -> Vec<String> {
    let mut out = Vec::new();
    collect_referenced_metrics(cond, &mut out);
    out
}

fn collect_referenced_metrics(cond: &RuleCondition, out: &mut Vec<String>) {
    if let Some(m) = cond.metric.as_ref().filter(|m| !m.is_empty()) {
        out.push(m.clone());
    }
    if let Some(all) = &cond.all {
        for c in all.iter().flatten() {
            collect_referenced_metrics(c, out);
        }
    }
    if let Some(any) = &cond.any {
        for c in any.iter().flatten() {
            collect_referenced_metrics(c, out);
        }
    }
    if let Some(not) = &cond.not {
        collect_referenced_metrics(not, out);
    }
}

/// Extracts the rule id from a `finding.<ruleId>.fired` metric key.
pub fn finding_rule_id(metric: &str) -> Option<String> {
    const PREFIX: &str = "finding.";
    const SUFFIX: &str = ".fired";
    if metric.len() > PREFIX.len() + SUFFIX.len()
        && metric[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
        && metric[metric.len() - SUFFIX.len()..].eq_ignore_ascii_case(SUFFIX)
    {
        Some(metric[PREFIX.len()..metric.len() - SUFFIX.len()].to_string())
    } else {
        None
    }
}

fn references_finding(cond: &RuleCondition) -> bool {
    if let Some(m) = &cond.metric {
        if m.len() >= "finding.".len() && m[.."finding.".len()].eq_ignore_ascii_case("finding.") {
            return true;
        }
    }
    if let Some(all) = &cond.all {
        if all.iter().flatten().any(references_finding) {
            return true;
        }
    }
    if let Some(any) = &cond.any {
        if any.iter().flatten().any(references_finding) {
            return true;
        }
    }
    if let Some(not) = &cond.not {
        if references_finding(not) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Placeholder templates
// ---------------------------------------------------------------------------------------------

fn is_placeholder_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

/// Replaces `{metric.key}` placeholders from the bag; unknown placeholders stay as-is.
pub fn resolve_template(template: &str, bag: &MetricBag) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            let mut j = i + 1;
            while j < chars.len() && is_placeholder_char(chars[j]) {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && chars[j] == '}' {
                let key: String = chars[i + 1..j].iter().collect();
                if let Some(v) = bag.get(&key) {
                    out.push_str(&format_value(Some(v)));
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Strict placeholder resolution: returns None if any placeholder is absent from the bag.
pub fn try_resolve_impact_text(template: Option<&str>, bag: &MetricBag) -> Option<String> {
    let template = template.filter(|t| !t.trim().is_empty())?;
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut all_resolved = true;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            let mut j = i + 1;
            while j < chars.len() && is_placeholder_char(chars[j]) {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && chars[j] == '}' {
                let key: String = chars[i + 1..j].iter().collect();
                if let Some(v) = bag.get(&key) {
                    out.push_str(&format_value(Some(v)));
                } else {
                    all_resolved = false;
                    out.extend(&chars[i..=j]);
                }
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    all_resolved.then_some(out)
}

fn resolve_body(rule: &Rule, bag: &MetricBag) -> String {
    let body = if rule.body.is_empty() {
        rule.title.as_str()
    } else {
        rule.body.as_str()
    };
    resolve_template(body, bag)
}

// ---------------------------------------------------------------------------------------------
// Sustained conditions
// ---------------------------------------------------------------------------------------------

fn history_samples<'a>(metric: &str, history: &'a HistorySnapshot) -> Option<&'a [f64]> {
    if metric.eq_ignore_ascii_case("cpu.percent") {
        Some(&history.cpu)
    } else if metric.eq_ignore_ascii_case("mem.percent") {
        Some(&history.ram)
    } else if metric.eq_ignore_ascii_case("disk.percent") {
        Some(&history.disk)
    } else {
        None
    }
}

fn evaluate_with_sustain(
    lr: &LoadedRule,
    bag: &MetricBag,
    history: Option<&HistorySnapshot>,
    aggregate: Option<&AggregateFn>,
) -> (bool, Option<String>, bool) {
    let cond = &lr.rule.condition;
    let Some(seconds) = lr.rule.sustained_for_seconds.filter(|s| *s > 0) else {
        return match evaluate_condition(cond, bag, aggregate) {
            Ok(v) => (v, None, false),
            Err(e) => (false, Some(e), false),
        };
    };

    let is_single_leaf = cond.all.is_none()
        && cond.any.is_none()
        && cond.not.is_none()
        && cond.metric.as_deref().is_some_and(|m| !m.trim().is_empty())
        && cond.op.as_deref().is_some_and(|o| !o.trim().is_empty())
        && !cond
            .op
            .as_deref()
            .unwrap_or("")
            .eq_ignore_ascii_case("exists");

    let metric = cond.metric.as_deref().unwrap_or("");
    let has_history_metric = metric.eq_ignore_ascii_case("cpu.percent")
        || metric.eq_ignore_ascii_case("mem.percent")
        || metric.eq_ignore_ascii_case("disk.percent");
    if is_single_leaf && has_history_metric {
        match history {
            None => {
                match evaluate_condition(cond, bag, aggregate) {
                    Err(e) => return (false, Some(e), false),
                    Ok(false) => return (false, None, false),
                    Ok(true) => {
                        return (
                            false,
                            Some(format!(
                                "a saved snapshot has no history to check the {seconds}s window against"
                            )),
                            true,
                        );
                    }
                }
            }
            Some(history) => {
                let samples = history_samples(metric, history).unwrap_or(&[]);
                let poll_seconds = history.poll_interval_seconds.max(0.1);
                let samples_needed = ((seconds as f64 / poll_seconds).ceil() as i64).max(1) as usize;
                let available = samples_needed.min(samples.len());
                let start = samples.len() - available;
                for &sample in &samples[start..] {
                    let mut sample_bag = bag.clone();
                    sample_bag.insert(metric, sample);
                    match evaluate_condition(cond, &sample_bag, aggregate) {
                        Ok(true) => {}
                        Ok(false) => return (false, None, false),
                        Err(e) => return (false, Some(e), false),
                    }
                }
                if available >= samples_needed {
                    return (true, None, false);
                }
                let error = if samples_needed > HISTORY_CAPACITY {
                    format!(
                        "the {seconds}s window is longer than the {HISTORY_CAPACITY}-sample history kept at this poll interval"
                    )
                } else {
                    format!("not enough history yet for the {seconds}s window")
                };
                return (false, Some(error), true);
            }
        }
    }

    // No history available for this metric/shape - degrade to instantaneous.
    match evaluate_condition(cond, bag, aggregate) {
        Ok(v) => (v, None, false),
        Err(e) => (false, Some(e), false),
    }
}

// ---------------------------------------------------------------------------------------------
// Rules engine
// ---------------------------------------------------------------------------------------------

struct PreviewOutcome {
    results: Vec<RulePreviewResult>,
    augmented: MetricBag,
    not_enough_history: HashSet<String>,
}

pub struct RulesEngine {
    rules_dir: PathBuf,
    settings_dir: PathBuf,
    loaded_rules: Vec<LoadedRule>,
    validation_results: Vec<RuleValidationResult>,
    overrides: HashMap<String, RuleOverride>,
    suppressions: Vec<RuleSuppression>,
    history: Option<HistorySnapshot>,
    aggregate_provider: Option<AggregateFn>,
}

impl RulesEngine {
    /// Creates an engine pointed at a Rules directory and a settings directory. Loads
    /// overrides and suppressions from the settings directory; call [`Self::load_packs`] to
    /// load the rule files.
    pub fn new(rules_dir: PathBuf, settings_dir: PathBuf) -> Self {
        let overrides = Self::load_overrides(&settings_dir.join("rules-overrides.json"));
        let suppressions = Self::load_suppressions(&settings_dir.join("suppressions.json"));
        Self {
            rules_dir,
            settings_dir,
            loaded_rules: Vec::new(),
            validation_results: Vec::new(),
            overrides,
            suppressions,
            history: None,
            aggregate_provider: None,
        }
    }

    pub fn rules_dir(&self) -> &Path {
        &self.rules_dir
    }

    pub fn settings_dir(&self) -> &Path {
        &self.settings_dir
    }

    pub fn rules(&self) -> &[LoadedRule] {
        &self.loaded_rules
    }

    pub fn validation_results(&self) -> &[RuleValidationResult] {
        &self.validation_results
    }

    pub fn set_history(&mut self, history: Option<HistorySnapshot>) {
        self.history = history;
    }

    pub fn set_aggregate_provider(&mut self, provider: Option<AggregateFn>) {
        self.aggregate_provider = provider;
    }

    /// Writes the built-in pack into `rules_dir` when it is missing or has a stale
    /// PackVersion stamp. User edits live in user-overrides.json, so rewriting is safe.
    pub fn seed_built_in_pack(rules_dir: &Path) -> std::io::Result<()> {
        fs::create_dir_all(rules_dir)?;
        let path = rules_dir.join(BUILT_IN_PACK_FILE_NAME);
        let needs_write = match fs::read_to_string(&path) {
            Ok(text) => {
                let version = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| {
                        v.as_object().and_then(|o| {
                            o.iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case("PackVersion"))
                                .and_then(|(_, val)| val.as_i64())
                        })
                    })
                    .unwrap_or(0);
                version != BUILT_IN_PACK_VERSION
            }
            Err(_) => true,
        };
        if needs_write {
            write_text_atomic(&path, BUILT_IN_PACK_JSON)?;
        }
        Ok(())
    }

    pub fn load_packs(&mut self) {
        let _ = fs::create_dir_all(&self.rules_dir);
        let mut results: Vec<RuleValidationResult> = Vec::new();
        let mut by_id: Vec<LoadedRule> = Vec::new();

        let mut files: Vec<PathBuf> = fs::read_dir(&self.rules_dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.extension()
                            .and_then(|x| x.to_str())
                            .is_some_and(|x| x.eq_ignore_ascii_case("json"))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let is_user_overrides = |p: &Path| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(USER_OVERRIDES_FILE_NAME))
        };
        let user_overrides_file = files.iter().find(|p| is_user_overrides(p)).cloned();
        files.retain(|p| !is_user_overrides(p));
        files.sort_by_key(|p| p.to_string_lossy().to_ascii_lowercase());

        for path in &files {
            Self::load_one_file(path, &mut by_id, &mut results, false);
        }
        if let Some(path) = &user_overrides_file {
            Self::load_one_file(path, &mut by_id, &mut results, true);
        }

        self.loaded_rules = by_id;
        self.validation_results = results;
        self.apply_overrides();
    }

    fn load_one_file(
        path: &Path,
        by_id: &mut Vec<LoadedRule>,
        results: &mut Vec<RuleValidationResult>,
        is_override_file: bool,
    ) {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let mut vr = RuleValidationResult {
            file_name: file_name.clone(),
            is_valid: true,
            rule_count: 0,
            warnings: Vec::new(),
        };

        let pack: RulePackFile = match fs::read_to_string(path) {
            Ok(json) if json.trim().is_empty() => RulePackFile::default(),
            Ok(json) => match serde_json::from_str::<RulePackFile>(&json) {
                Ok(p) => p,
                Err(e) => {
                    vr.is_valid = false;
                    vr.warnings.push(format!("Parse error: {e}"));
                    results.push(vr);
                    return;
                }
            },
            Err(e) => {
                vr.is_valid = false;
                vr.warnings.push(format!("Parse error: {e}"));
                results.push(vr);
                return;
            }
        };

        let is_built_in = file_name.eq_ignore_ascii_case(BUILT_IN_PACK_FILE_NAME);
        let mut loaded_count = 0usize;

        for rule in pack.rules.into_iter() {
            let Some(rule) = rule else {
                vr.warnings
                    .push("A rule with no Id was skipped.".to_string());
                continue;
            };
            if rule.id.trim().is_empty() {
                vr.warnings
                    .push("A rule with no Id was skipped.".to_string());
                continue;
            }
            if let Some(err) = validate_condition(Some(&rule.condition)) {
                vr.warnings
                    .push(format!("Rule '{}': {err} - rule disabled.", rule.id));
                continue;
            }
            // serde defaults already normalized null/missing Title/Body/Category to "".
            let mut seen_unknown: Vec<String> = Vec::new();
            for unknown in find_unknown_metrics(&rule.condition) {
                if !seen_unknown.iter().any(|u| u.eq_ignore_ascii_case(&unknown)) {
                    seen_unknown.push(unknown.clone());
                    vr.warnings.push(format!(
                        "Rule '{}': references unrecognized metric key '{}' (will simply never match if it's really absent from the live metric bag).",
                        rule.id, unknown
                    ));
                }
            }
            let existing_idx = by_id
                .iter()
                .position(|lr| lr.rule.id.eq_ignore_ascii_case(&rule.id));
            if !is_override_file && existing_idx.is_some() {
                vr.warnings.push(format!(
                    "Rule '{}': duplicate id (already loaded from another pack) - skipped.",
                    rule.id
                ));
                continue;
            }
            let loaded = LoadedRule {
                effective_severity: rule.severity,
                rule,
                source_file: file_name.clone(),
                is_built_in,
                is_user_override: is_override_file,
                enabled: true,
            };
            if let Some(idx) = existing_idx {
                by_id[idx] = loaded;
            } else {
                by_id.push(loaded);
            }
            loaded_count += 1;
        }

        vr.rule_count = loaded_count;
        results.push(vr);
    }

    fn apply_overrides(&mut self) {
        for lr in &mut self.loaded_rules {
            if let Some(ov) = self.overrides.get(&lr.rule.id.to_ascii_lowercase()) {
                lr.enabled = ov.enabled.unwrap_or(true);
                lr.effective_severity = ov.severity_override.unwrap_or(lr.rule.severity);
            } else {
                lr.enabled = true;
                lr.effective_severity = lr.rule.severity;
            }
        }
    }

    fn aggregate(&self) -> Option<&AggregateFn> {
        self.aggregate_provider.as_ref()
    }

    fn preview_all_internal(&self, base_bag: &MetricBag, use_live_history: bool) -> PreviewOutcome {
        let history = if use_live_history {
            self.history.as_ref()
        } else {
            None
        };
        let mut bag = base_bag.clone();
        let mut results = Vec::new();
        let mut not_enough_history = HashSet::new();

        let (non_composite, composite): (Vec<&LoadedRule>, Vec<&LoadedRule>) = self
            .loaded_rules
            .iter()
            .partition(|lr| !references_finding(&lr.rule.condition));

        for lr in non_composite {
            let (condition_true, error, not_enough) =
                evaluate_with_sustain(lr, &bag, history, self.aggregate());
            let fired = lr.enabled && condition_true;
            bag.insert(
                &format!("finding.{}.fired", lr.rule.id),
                Value::Bool(fired),
            );
            if not_enough {
                not_enough_history.insert(lr.rule.id.to_ascii_lowercase());
            }
            results.push(RulePreviewResult {
                rule: lr.clone(),
                would_fire: fired,
                error,
            });
        }
        for lr in composite {
            let (condition_true, error, not_enough) =
                evaluate_with_sustain(lr, &bag, history, self.aggregate());
            let fired = lr.enabled && condition_true;
            if not_enough {
                not_enough_history.insert(lr.rule.id.to_ascii_lowercase());
            }
            results.push(RulePreviewResult {
                rule: lr.clone(),
                would_fire: fired,
                error,
            });
        }

        PreviewOutcome {
            results,
            augmented: bag,
            not_enough_history,
        }
    }

    /// Every loaded rule's raw would-fire outcome against `bag` (live history included).
    pub fn preview_all(&self, base_bag: &MetricBag) -> Vec<RulePreviewResult> {
        self.preview_all_internal(base_bag, true).results
    }

    /// Like [`Self::preview_all`] but against a saved snapshot: no live history is mixed in.
    pub fn preview_all_against_snapshot(&self, snapshot_bag: &MetricBag) -> Vec<RulePreviewResult> {
        self.preview_all_internal(snapshot_bag, false).results
    }

    /// Evaluates the live Health Check feed: converts firing rules to findings, routes
    /// suppressed findings separately, and lists enabled rules that could not be checked.
    pub fn evaluate(
        &self,
        bag: &MetricBag,
        unavailable_metrics: &HashSet<String>,
    ) -> RuleEvaluationResult {
        let preview = self.preview_all_internal(bag, true);

        let unavailable_lower: HashSet<String> = unavailable_metrics
            .iter()
            .map(|m| m.to_ascii_lowercase())
            .collect();
        let is_unavailable = |metric: &str| unavailable_lower.contains(&metric.to_ascii_lowercase());

        let mut undecided: HashSet<String> = HashSet::new();
        for p in &preview.results {
            if !p.rule.enabled {
                continue;
            }
            let r = &p.rule.rule;
            let not_decided = preview
                .not_enough_history
                .contains(&r.id.to_ascii_lowercase())
                || all_referenced_metrics(&r.condition)
                    .iter()
                    .any(|m| is_unavailable(m));
            if not_decided {
                undecided.insert(r.id.to_ascii_lowercase());
            }
        }

        let mut result = RuleEvaluationResult::default();
        let now = Utc::now();

        for p in &preview.results {
            if !p.rule.enabled {
                continue;
            }
            let rule = &p.rule.rule;

            let mut unavailable_refs: Vec<String> = Vec::new();
            for m in all_referenced_metrics(&rule.condition) {
                if is_unavailable(&m)
                    && !unavailable_refs
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(&m))
                {
                    unavailable_refs.push(m);
                }
            }
            if !unavailable_refs.is_empty() {
                result.could_not_check.push(CouldNotEvaluateInfo {
                    rule_id: rule.id.clone(),
                    title: rule.title.clone(),
                    unavailable_metrics: unavailable_refs,
                });
                continue;
            }

            if preview
                .not_enough_history
                .contains(&rule.id.to_ascii_lowercase())
            {
                result.could_not_check.push(CouldNotEvaluateInfo {
                    rule_id: rule.id.clone(),
                    title: rule.title.clone(),
                    unavailable_metrics: vec![format!(
                        "{} history for {}s",
                        rule.condition.metric.as_deref().unwrap_or(""),
                        rule.sustained_for_seconds.unwrap_or(0)
                    )],
                });
                continue;
            }

            let mut undecided_inputs: Vec<String> = Vec::new();
            for m in all_referenced_metrics(&rule.condition) {
                if let Some(id) = finding_rule_id(&m) {
                    if undecided.contains(&id.to_ascii_lowercase()) {
                        let text = format!("{m} (that rule couldn't be checked)");
                        if !undecided_inputs
                            .iter()
                            .any(|u| u.eq_ignore_ascii_case(&text))
                        {
                            undecided_inputs.push(text);
                        }
                    }
                }
            }
            if !undecided_inputs.is_empty() {
                result.could_not_check.push(CouldNotEvaluateInfo {
                    rule_id: rule.id.clone(),
                    title: rule.title.clone(),
                    unavailable_metrics: undecided_inputs,
                });
                continue;
            }

            if !p.would_fire {
                continue;
            }

            let mut readings = Vec::new();
            let _ = evaluate_condition_capturing(
                &rule.condition,
                &preview.augmented,
                &mut readings,
                self.aggregate(),
            );

            let severity = p.rule.effective_severity;
            let mut evidence: Vec<EvidenceItem> = Vec::new();
            for r in &readings {
                if !evidence.iter().any(|e| e.label == r.metric) {
                    evidence.push(EvidenceItem {
                        label: r.metric.clone(),
                        value: r.actual_value_text.clone(),
                    });
                }
            }

            let issue = HealthIssue {
                message: resolve_body(rule, &preview.augmented),
                is_critical: severity == RuleSeverity::High,
                rule_id: Some(rule.id.clone()),
                title: Some(rule.title.clone()),
                severity,
                confidence: rule.confidence,
                category: Some(rule.category.clone()),
                docs_url: rule.docs_url.clone(),
                group_key: rule.group_key.clone(),
                plain_english_message: rule
                    .plain_english_body
                    .as_deref()
                    .filter(|b| !b.is_empty())
                    .map(|b| resolve_template(b, &preview.augmented)),
                explainer_id: rule.explainer_id.clone(),
                counter_evidence: rule.counter_evidence.clone(),
                impact_text: try_resolve_impact_text(
                    rule.impact_template.as_deref(),
                    &preview.augmented,
                ),
                condition_readings: readings,
                evidence,
                action_ids: rule.action_ids.clone(),
            };

            let suppressed = self.suppressions.iter().any(|s| {
                s.rule_id.eq_ignore_ascii_case(&rule.id)
                    && s.expires_utc.is_none_or(|e| e > now)
            });
            if suppressed {
                result.suppressed.push(issue);
            } else {
                result.findings.push(issue);
            }
        }

        result
    }

    // ----- overrides / suppressions persistence --------------------------------------------

    fn load_overrides(path: &Path) -> HashMap<String, RuleOverride> {
        let mut result = HashMap::new();
        let Ok(text) = fs::read_to_string(path) else {
            return result;
        };
        let Ok(map) = serde_json::from_str::<HashMap<String, Option<RuleOverride>>>(&text) else {
            return result;
        };
        for (key, value) in map {
            if let Some(v) = value {
                if !key.trim().is_empty() {
                    result.entry(key.to_ascii_lowercase()).or_insert(v);
                }
            }
        }
        result
    }

    fn load_suppressions(path: &Path) -> Vec<RuleSuppression> {
        let Ok(text) = fs::read_to_string(path) else {
            return Vec::new();
        };
        match serde_json::from_str::<Vec<Option<RuleSuppression>>>(&text) {
            Ok(list) => list.into_iter().flatten().collect(),
            Err(_) => Vec::new(),
        }
    }

    fn save_overrides(&self) {
        let path = self.settings_dir.join("rules-overrides.json");
        let mut map = Map::new();
        let mut keys: Vec<&String> = self.overrides.keys().collect();
        keys.sort();
        for key in keys {
            let value = &self.overrides[key];
            // Prefer the canonical rule id casing when the rule is loaded.
            let display_key = self
                .loaded_rules
                .iter()
                .find(|lr| lr.rule.id.eq_ignore_ascii_case(key))
                .map(|lr| lr.rule.id.clone())
                .unwrap_or_else(|| key.clone());
            if let Ok(v) = serde_json::to_value(value) {
                map.insert(display_key, v);
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(&Value::Object(map)) {
            let _ = write_text_atomic(&path, &json);
        }
    }

    fn save_suppressions(&self) {
        let path = self.settings_dir.join("suppressions.json");
        if let Ok(json) = serde_json::to_string_pretty(&self.suppressions) {
            let _ = write_text_atomic(&path, &json);
        }
    }

    /// Sets enable/disable and/or severity override for a rule id, persists to
    /// rules-overrides.json, and reapplies overrides to the loaded rules.
    pub fn set_override(
        &mut self,
        rule_id: &str,
        enabled: Option<bool>,
        severity_override: Option<RuleSeverity>,
    ) {
        let entry = self
            .overrides
            .entry(rule_id.to_ascii_lowercase())
            .or_default();
        if let Some(e) = enabled {
            entry.enabled = Some(e);
        }
        if let Some(s) = severity_override {
            entry.severity_override = Some(s);
        }
        self.save_overrides();
        self.apply_overrides();
    }

    /// Snoozes/ignores a rule; replaces any existing suppression for the same id.
    pub fn suppress(&mut self, rule_id: &str, reason: &str, expires_utc: Option<DateTime<Utc>>) {
        self.suppressions
            .retain(|s| !s.rule_id.eq_ignore_ascii_case(rule_id));
        self.suppressions.push(RuleSuppression {
            rule_id: rule_id.to_string(),
            reason: reason.to_string(),
            created_utc: Utc::now(),
            expires_utc,
        });
        self.save_suppressions();
    }

    pub fn clear_suppression(&mut self, rule_id: &str) {
        let before = self.suppressions.len();
        self.suppressions
            .retain(|s| !s.rule_id.eq_ignore_ascii_case(rule_id));
        if self.suppressions.len() != before {
            self.save_suppressions();
        }
    }

    pub fn suppressions(&self) -> &[RuleSuppression] {
        &self.suppressions
    }

    // ----- user pack editing / import / export ---------------------------------------------

    pub fn parse_pack_file(json: &str) -> Result<RulePackFile, serde_json::Error> {
        let mut file: RulePackFile = serde_json::from_str(json)?;
        file.rules.retain(|r| r.is_some());
        Ok(file)
    }

    fn read_pack_file(path: &Path) -> (RulePackFile, bool) {
        let empty = || RulePackFile {
            pack_name: "My rules".to_string(),
            rules: Vec::new(),
        };
        let Ok(text) = fs::read_to_string(path) else {
            // Missing file is an empty pack; an IO error on an existing file counts as unreadable.
            return (empty(), path.exists());
        };
        if text.trim().is_empty() {
            return (empty(), false);
        }
        match Self::parse_pack_file(&text) {
            Ok(mut file) => {
                if file.pack_name.is_empty() {
                    file.pack_name = "My rules".to_string();
                }
                (file, false)
            }
            Err(_) => (empty(), true),
        }
    }

    fn user_overrides_path(&self) -> PathBuf {
        self.rules_dir.join(USER_OVERRIDES_FILE_NAME)
    }

    fn read_user_pack_for_write(&self) -> Result<RulePackFile, String> {
        let path = self.user_overrides_path();
        let (file, unreadable) = Self::read_pack_file(&path);
        if unreadable {
            let ts = Utc::now().format("%Y%m%d%H%M%S");
            let bak = path.with_file_name(format!(
                "{}.corrupt-{}.bak",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("user-overrides.json"),
                ts
            ));
            fs::copy(&path, &bak)
                .map_err(|e| format!("couldn't back up unreadable {}: {e}", path.display()))?;
        }
        Ok(file)
    }

    fn write_pack_file(&self, path: &Path, file: &RulePackFile) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
        write_text_atomic(path, &json).map_err(|e| e.to_string())
    }

    /// Writes (or updates) one rule into user-overrides.json and reloads the packs.
    pub fn save_user_rule(&mut self, rule: Rule) -> Result<(), String> {
        let mut file = self.read_user_pack_for_write()?;
        let idx = file.rules.iter().position(|r| {
            r.as_ref()
                .is_some_and(|x| x.id.eq_ignore_ascii_case(&rule.id))
        });
        match idx {
            Some(i) => file.rules[i] = Some(rule),
            None => file.rules.push(Some(rule)),
        }
        let path = self.user_overrides_path();
        self.write_pack_file(&path, &file)?;
        self.load_packs();
        Ok(())
    }

    /// Commits incoming rules into user-overrides.json tagged with provenance fields.
    pub fn import_rules(&mut self, rules: Vec<Rule>, source_file_name: &str) -> Result<(), String> {
        let mut file = self.read_user_pack_for_write()?;
        for mut rule in rules {
            rule.imported_from_file = true;
            rule.import_source_file_name = Some(source_file_name.to_string());
            let idx = file.rules.iter().position(|r| {
                r.as_ref()
                    .is_some_and(|x| x.id.eq_ignore_ascii_case(&rule.id))
            });
            match idx {
                Some(i) => file.rules[i] = Some(rule),
                None => file.rules.push(Some(rule)),
            }
        }
        let path = self.user_overrides_path();
        self.write_pack_file(&path, &file)?;
        self.load_packs();
        Ok(())
    }

    /// The user's own pack (never the built-in one). Errors when the file exists but is unreadable.
    pub fn get_user_pack(&self) -> Result<RulePackFile, String> {
        let path = self.user_overrides_path();
        let (file, unreadable) = Self::read_pack_file(&path);
        if unreadable {
            return Err(format!(
                "{USER_OVERRIDES_FILE_NAME} couldn't be read or parsed - fix or remove it, then export again."
            ));
        }
        Ok(file)
    }
}

fn write_text_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let suffix = {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    };
    let tmp = path.with_file_name(format!("{file_name}.{suffix:x}{:x}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        fs::write(&tmp, contents)?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

impl Default for LoadedRule {
    fn default() -> Self {
        Self {
            rule: Rule::default(),
            source_file: String::new(),
            is_built_in: false,
            is_user_override: false,
            enabled: true,
            effective_severity: RuleSeverity::Medium,
        }
    }
}
