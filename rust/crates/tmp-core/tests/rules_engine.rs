#![allow(clippy::bool_assert_comparison)]

use chrono::{Duration, Utc};
use serde_json::json;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::TempDir;
use tmp_core::health_history::{compute_aggregate, parse_jsonl};
use tmp_core::rules::*;

struct Fixture {
    _dir: TempDir,
    rules_dir: PathBuf,
    settings_dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let rules_dir = dir.path().join("Rules");
        let settings_dir = dir.path().join("Settings");
        fs::create_dir_all(&rules_dir).unwrap();
        fs::create_dir_all(&settings_dir).unwrap();
        Self {
            _dir: dir,
            rules_dir,
            settings_dir,
        }
    }

    fn write(&self, name: &str, json: &str) -> PathBuf {
        let path = self.rules_dir.join(name);
        fs::write(&path, json).unwrap();
        path
    }

    fn engine(&self) -> RulesEngine {
        let mut engine = RulesEngine::new(self.rules_dir.clone(), self.settings_dir.clone());
        engine.load_packs();
        engine
    }

    fn seeded_engine(&self) -> RulesEngine {
        RulesEngine::seed_built_in_pack(&self.rules_dir).unwrap();
        self.engine()
    }
}

fn empty_unavailable() -> HashSet<String> {
    HashSet::new()
}

#[test]
fn built_in_pack_seeds_and_loads_cleanly() {
    let fx = Fixture::new();
    let engine = fx.seeded_engine();
    assert_eq!(engine.rules().len(), 17);
    assert_eq!(engine.validation_results().len(), 1);
    let vr = &engine.validation_results()[0];
    assert_eq!(vr.file_name, "built-in-pack.json");
    assert!(vr.is_valid);
    assert_eq!(vr.rule_count, 17);
    assert!(vr.warnings.is_empty(), "warnings: {:?}", vr.warnings);
    assert!(engine.rules().iter().all(|r| r.is_built_in));
    assert!(engine.rules().iter().all(|r| r.enabled));
    let ids: Vec<&str> = engine.rules().iter().map(|r| r.rule.id.as_str()).collect();
    assert!(ids.contains(&"builtin.disk.volume-full-critical"));
    assert!(ids.contains(&"builtin.system.multiple-issues"));
}

#[test]
fn seeding_is_idempotent_and_refreshes_stale_version() {
    let fx = Fixture::new();
    RulesEngine::seed_built_in_pack(&fx.rules_dir).unwrap();
    let pack_path = fx.rules_dir.join("built-in-pack.json");
    let first = fs::read_to_string(&pack_path).unwrap();
    assert!(first.contains("\"PackVersion\": 2"));

    // Stale version gets rewritten
    fs::write(&pack_path, r#"{"PackName":"stale","PackVersion":1,"Rules":[]}"#).unwrap();
    RulesEngine::seed_built_in_pack(&fx.rules_dir).unwrap();
    let rewritten = fs::read_to_string(&pack_path).unwrap();
    assert!(rewritten.contains("\"built-inpack\"") || rewritten.contains("builtin.disk.volume-full-critical"));

    // User-edited file with the current version is left alone
    let custom = rewritten.replace("\"PackVersion\": 2", "\"PackVersion\": 2, \"Note\": \"kept\"");
    fs::write(&pack_path, &custom).unwrap();
    RulesEngine::seed_built_in_pack(&fx.rules_dir).unwrap();
    assert_eq!(fs::read_to_string(&pack_path).unwrap(), custom);
}

fn built_in_bag() -> MetricBag {
    let mut bag = MetricBag::new();
    bag.insert("cpu.percent", 10.0);
    bag.insert("cpu.clockGhz", 4.2);
    bag.insert("mem.percent", 40.0);
    bag.insert("mem.availablePercent", 60.0);
    bag.insert("mem.pageFilePercent", 20.0);
    bag.insert("mem.hardFaultsPerSec", 0.0);
    bag.insert("mem.committedGb", 8.0);
    bag.insert("disk.percent", 5.0);
    bag.insert("disk.maxPercentUsed", 40.0);
    bag.insert("disk.maxPercentUsedLabel", "C:");
    bag.insert("disk.anyDirty", false);
    bag.insert("disk.dirtyLabel", "");
    bag.insert("disk.anyHealthWarning", false);
    bag.insert("disk.healthWarningLabel", "");
    bag.insert("disk.healthWarningText", "");
    bag.insert("network.hasErrors", false);
    bag.insert("network.receiveBps", 0.0);
    bag.insert("network.sendBps", 0.0);
    bag.insert("thermal.cpuPackageC", 45.0);
    bag.insert("thermal.deadFanDetected", false);
    bag.insert("services.failedCount", 0.0);
    bag.insert("system.rebootPending", false);
    bag.insert("system.outdatedDriverCount", 0.0);
    bag.insert("system.multipleAvActive", false);
    bag.insert("process.defenderCpuPercent", 0.0);
    bag.insert("process.defenderRunning", true);
    bag
}

#[test]
fn healthy_bag_fires_nothing() {
    let fx = Fixture::new();
    let engine = fx.seeded_engine();
    let result = engine.evaluate(&built_in_bag(), &empty_unavailable());
    assert!(result.findings.is_empty(), "findings: {:?}", result.findings);
    assert!(result.suppressed.is_empty());
    // A currently-low CPU settles the sustained rule immediately (clean, not undecided).
    assert!(result.could_not_check.is_empty());
}

#[test]
fn disk_warning_and_critical_thresholds_produce_resolved_findings() {
    let fx = Fixture::new();
    let engine = fx.seeded_engine();

    let mut bag = built_in_bag();
    bag.insert("disk.maxPercentUsed", 95.0);
    bag.insert("disk.maxPercentUsedLabel", "D:");
    let result = engine.evaluate(&bag, &empty_unavailable());
    let ids: Vec<&str> = result
        .findings
        .iter()
        .filter_map(|f| f.rule_id.as_deref())
        .collect();
    assert!(ids.contains(&"builtin.disk.volume-full-warning"));
    assert!(!ids.contains(&"builtin.disk.volume-full-critical"));

    let warning = result
        .findings
        .iter()
        .find(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-warning"))
        .unwrap();
    assert_eq!(warning.message, "D: is 95% full");
    assert_eq!(
        warning.plain_english_message.as_deref(),
        Some("Your D: drive is running out of free space - it's 95% used up.")
    );
    assert_eq!(warning.impact_text.as_deref(), Some("95% of D: used"));
    assert_eq!(warning.title.as_deref(), Some("Disk nearly full"));
    assert_eq!(warning.category.as_deref(), Some("Storage"));
    assert_eq!(warning.group_key.as_deref(), Some("disk"));
    assert_eq!(warning.confidence, 90);
    assert_eq!(warning.severity, RuleSeverity::Medium);
    assert!(!warning.is_critical);
    assert_eq!(warning.confidence_word(), "likely");
    assert_eq!(warning.condition_readings.len(), 2);
    assert_eq!(warning.condition_readings[0].metric, "disk.maxPercentUsed");
    assert_eq!(warning.condition_readings[0].op, "gte");
    assert_eq!(warning.condition_readings[0].actual_value_text, "95");
    assert_eq!(warning.condition_readings[0].threshold_text, "90");
    assert!(!warning.condition_readings[0].was_unavailable);
    // Evidence deduplicates the metric read by both leaves.
    assert_eq!(warning.evidence.len(), 1);
    assert_eq!(warning.evidence[0].label, "disk.maxPercentUsed");
    assert_eq!(warning.evidence[0].value, "95");

    bag.insert("disk.maxPercentUsed", 97.0);
    let result = engine.evaluate(&bag, &empty_unavailable());
    let critical = result
        .findings
        .iter()
        .find(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-critical"))
        .unwrap();
    assert!(critical.is_critical);
    assert_eq!(critical.severity, RuleSeverity::High);
    assert_eq!(critical.explainer_id.as_deref(), Some("disk-full"));
    assert_eq!(critical.confidence_word(), "likely");
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-warning")));
}

#[test]
fn composite_rule_fires_only_when_both_inputs_fire() {
    let fx = Fixture::new();
    let engine = fx.seeded_engine();

    let mut bag = built_in_bag();
    bag.insert("disk.maxPercentUsed", 98.0);
    bag.insert("disk.maxPercentUsedLabel", "C:");
    bag.insert("system.rebootPending", true);
    let result = engine.evaluate(&bag, &empty_unavailable());
    let ids: Vec<&str> = result
        .findings
        .iter()
        .filter_map(|f| f.rule_id.as_deref())
        .collect();
    assert!(ids.contains(&"builtin.disk.volume-full-critical"));
    assert!(ids.contains(&"builtin.system.reboot-pending"));
    assert!(ids.contains(&"builtin.system.multiple-issues"));

    let composite = result
        .findings
        .iter()
        .find(|f| f.rule_id.as_deref() == Some("builtin.system.multiple-issues"))
        .unwrap();
    // Composite reading captures both finding.* leaves.
    assert_eq!(composite.condition_readings.len(), 2);
    assert!(composite.condition_readings[0]
        .metric
        .starts_with("finding.builtin.disk.volume-full-critical.fired"));

    // Without reboot pending the composite does not fire.
    bag.insert("system.rebootPending", false);
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.system.multiple-issues")));
}

#[test]
fn unavailable_metrics_route_rules_to_could_not_check() {
    let fx = Fixture::new();
    let engine = fx.seeded_engine();
    let mut bag = built_in_bag();
    bag.insert("disk.maxPercentUsed", 99.0);
    bag.insert("system.rebootPending", true);
    // Pretend the thermal sensor collector failed this pass.
    let thermal_keys: HashSet<String> = ["thermal.cpuPackageC", "thermal.deadFanDetected"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let result = engine.evaluate(&bag, &thermal_keys);
    for rule in ["builtin.cpu.hot-warning", "builtin.cpu.hot-critical", "builtin.thermal.dead-fan"] {
        assert!(result
            .could_not_check
            .iter()
            .any(|c| c.rule_id == rule), "expected {rule} in could_not_check");
        assert!(!result.findings.iter().any(|f| f.rule_id.as_deref() == Some(rule)));
    }
    let cnc = result
        .could_not_check
        .iter()
        .find(|c| c.rule_id == "builtin.cpu.hot-warning")
        .unwrap();
    assert_eq!(cnc.unavailable_metrics, vec!["thermal.cpuPackageC".to_string()]);
    assert_eq!(cnc.title, "CPU running hot");
    // The composite rule references a rule that couldn't be checked -> also could not check.
    // (Here the disk rule still fired and reboot pending still fired, so the composite can run;
    //  it only depends on those two rules, both decidable.)
    assert!(result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.system.multiple-issues")));
}

#[test]
fn composite_rule_is_undecided_when_input_rule_undecided() {
    let fx = Fixture::new();
    fx.write(
        "a.json",
        &json!({
            "PackName": "a",
            "Rules": [
                {"Id":"base","Title":"Base","Condition":{"Metric":"thermal.cpuPackageC","Op":"gte","Value":90}},
                {"Id":"comp","Title":"Comp","Condition":{"Metric":"finding.base.fired","Op":"eq","Value":true}}
            ]
        })
        .to_string(),
    );
    let engine = fx.engine();
    let mut bag = MetricBag::new();
    bag.insert("thermal.cpuPackageC", 95.0);
    let unavailable: HashSet<String> = ["thermal.cpuPackageC"].iter().map(|s| s.to_string()).collect();
    let result = engine.evaluate(&bag, &unavailable);
    let base = result.could_not_check.iter().find(|c| c.rule_id == "base").unwrap();
    assert_eq!(base.unavailable_metrics, vec!["thermal.cpuPackageC".to_string()]);
    let comp = result.could_not_check.iter().find(|c| c.rule_id == "comp").unwrap();
    assert_eq!(
        comp.unavailable_metrics,
        vec!["finding.base.fired (that rule couldn't be checked)".to_string()]
    );
    assert!(result.findings.is_empty());
}

#[test]
fn suppressions_snooze_findings_until_expiry() {
    let fx = Fixture::new();
    let mut engine = fx.seeded_engine();
    let mut bag = built_in_bag();
    bag.insert("disk.anyDirty", true);
    bag.insert("disk.dirtyLabel", "C:");

    let result = engine.evaluate(&bag, &empty_unavailable());
    assert_eq!(result.findings.len(), 1);
    assert_eq!(
        result.findings[0].rule_id.as_deref(),
        Some("builtin.disk.dirty-bit")
    );
    assert_eq!(
        result.findings[0].action_ids.as_deref(),
        Some(["storage.chkdsk-scan".to_string()].as_slice())
    );
    assert!(result.findings[0].has_fix_action());

    // Future expiry -> suppressed
    engine.suppress(
        "builtin.disk.dirty-bit",
        "planned maintenance",
        Some(Utc::now() + Duration::hours(1)),
    );
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(result.findings.is_empty());
    assert_eq!(result.suppressed.len(), 1);
    assert_eq!(result.suppressed[0].rule_id.as_deref(), Some("builtin.disk.dirty-bit"));

    // Expired suppression no longer hides the finding, but the record stays on disk
    engine.suppress(
        "builtin.disk.dirty-bit",
        "old snooze",
        Some(Utc::now() - Duration::minutes(1)),
    );
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert_eq!(result.findings.len(), 1);
    assert!(result.suppressed.is_empty());

    // Permanent suppression (None expiry) persists across engine instances
    engine.suppress("builtin.disk.dirty-bit", "ignore", None);
    let mut reloaded = RulesEngine::new(fx.rules_dir.clone(), fx.settings_dir.clone());
    reloaded.load_packs();
    let result = reloaded.evaluate(&bag, &empty_unavailable());
    assert!(result.findings.is_empty());
    assert_eq!(result.suppressed.len(), 1);

    reloaded.clear_suppression("BUILTIN.DISK.DIRTY-BIT");
    let result = reloaded.evaluate(&bag, &empty_unavailable());
    assert_eq!(result.findings.len(), 1);
    assert_eq!(reloaded.suppressions().len(), 0);
}

#[test]
fn overrides_disable_rules_and_change_severity_persistently() {
    let fx = Fixture::new();
    let mut engine = fx.seeded_engine();
    let mut bag = built_in_bag();
    bag.insert("disk.maxPercentUsed", 98.0);
    bag.insert("disk.maxPercentUsedLabel", "C:");

    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-critical")));

    // Severity override High -> Low
    engine.set_override(
        "builtin.disk.volume-full-critical",
        None,
        Some(RuleSeverity::Low),
    );
    let result = engine.evaluate(&bag, &empty_unavailable());
    let issue = result
        .findings
        .iter()
        .find(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-critical"))
        .unwrap();
    assert_eq!(issue.severity, RuleSeverity::Low);
    assert!(!issue.is_critical);
    assert_eq!(issue.confidence_word(), "likely");

    // Disable the rule -> it disappears from findings entirely (not even could-not-check)
    engine.set_override("builtin.disk.volume-full-critical", Some(false), None);
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-critical")));
    assert!(!result
        .could_not_check
        .iter()
        .any(|c| c.rule_id == "builtin.disk.volume-full-critical"));

    // Persisted across a fresh engine
    let overrides_text =
        fs::read_to_string(fx.settings_dir.join("rules-overrides.json")).unwrap();
    assert!(overrides_text.contains("builtin.disk.volume-full-critical"));
    assert!(overrides_text.contains("\"Enabled\": false"));
    assert!(overrides_text.contains("\"SeverityOverride\": \"Low\""));
    let mut reloaded = RulesEngine::new(fx.rules_dir.clone(), fx.settings_dir.clone());
    reloaded.load_packs();
    let lr = reloaded
        .rules()
        .iter()
        .find(|r| r.rule.id == "builtin.disk.volume-full-critical")
        .unwrap();
    assert!(!lr.enabled);
    assert_eq!(lr.effective_severity, RuleSeverity::Low);
    let result = reloaded.evaluate(&bag, &empty_unavailable());
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.disk.volume-full-critical")));
}

#[test]
fn pack_loading_handles_corrupt_duplicate_invalid_and_override_files() {
    let fx = Fixture::new();
    // Malformed pack disables only itself
    fx.write("00-broken.json", "{ not json");
    // Valid pack with a duplicate id, unknown op, null id, empty any, unknown metric, null rules list
    fx.write(
        "01-main.json",
        &json!({
            "PackName": "main",
            "Rules": [
                {"Id":"good","Title":"Good","Condition":{"Metric":"services.failedCount","Op":"gt","Value":0}},
                {"Id":"good","Title":"Dup","Condition":{"Metric":"cpu.percent","Op":"gt","Value":1}},
                {"Id":"badop","Condition":{"Metric":"cpu.percent","Op":"wat","Value":1}},
                {"Id":"","Condition":{"Metric":"cpu.percent","Op":"gt","Value":1}},
                null,
                {"Id":"empty","Condition":{"Any":[]}},
                {"Id":"unk","Condition":{"Metric":"weird.metric","Op":"exists"}},
                {"Condition": null}
            ]
        })
        .to_string(),
    );
    fx.write("02-null.json", r#"{"PackName":"nulls","Rules":null}"#);
    // Later pack redefines 'good' via user-overrides.json (allowed replacement)
    fx.write(
        "user-overrides.json",
        &json!({
            "PackName": "mine",
            "Rules": [
                {"Id":"GOOD","Title":"Overridden","Body":"overridden body","Severity":"High",
                 "Condition":{"Metric":"services.failedCount","Op":"gt","Value":2}}
            ]
        })
        .to_string(),
    );

    let engine = fx.engine();
    let results = engine.validation_results();
    assert_eq!(results.len(), 4);

    let broken = results.iter().find(|r| r.file_name == "00-broken.json").unwrap();
    assert!(!broken.is_valid);
    assert_eq!(broken.rule_count, 0);
    assert!(broken.warnings[0].starts_with("Parse error:"));

    let main = results.iter().find(|r| r.file_name == "01-main.json").unwrap();
    assert!(main.is_valid);
    assert_eq!(main.rule_count, 2); // good + unk (unknown metric is only a warning)
    assert!(main.warnings.iter().any(|w| w.contains("duplicate id")));
    assert!(main.warnings.iter().any(|w| w.contains("unknown operator 'wat'")));
    assert!(main.warnings.iter().any(|w| w.contains("'any' has no child conditions")));
    assert!(main.warnings.iter().any(|w| w.contains("unrecognized metric key 'weird.metric'")));
    assert!(main.warnings.iter().any(|w| w.contains("no Id")));

    let nulls = results.iter().find(|r| r.file_name == "02-null.json").unwrap();
    assert!(nulls.is_valid);
    assert_eq!(nulls.rule_count, 0);

    let mine = results.iter().find(|r| r.file_name == "user-overrides.json").unwrap();
    assert!(mine.is_valid);
    assert_eq!(mine.rule_count, 1);

    // Replacement applied
    let good = engine.rules().iter().find(|r| r.rule.id.eq_ignore_ascii_case("good")).unwrap();
    assert_eq!(good.rule.title, "Overridden");
    assert_eq!(good.rule.body, "overridden body");
    assert!(good.is_user_override);
    assert_eq!(good.source_file, "user-overrides.json");
    assert_eq!(good.effective_severity, RuleSeverity::High);
    // No duplicate 'good' entry
    assert_eq!(
        engine.rules().iter().filter(|r| r.rule.id.eq_ignore_ascii_case("good")).count(),
        1
    );

    let mut bag = MetricBag::new();
    bag.insert("services.failedCount", 3.0);
    let result = engine.evaluate(&bag, &empty_unavailable());
    let issue = result.findings.iter().find(|f| f.rule_id.as_deref() == Some("GOOD")).unwrap();
    assert_eq!(issue.message, "overridden body");
    assert!(issue.is_critical);
    assert_eq!(issue.severity, RuleSeverity::High);
}

#[test]
fn condition_operators_and_edge_cases() {
    let bag_closure = || {
        let mut bag = MetricBag::new();
        bag.insert("num", 5.0);
        bag.insert("flag", true);
        bag.insert("text", "Hello");
        bag.insert("numericText", "42.5");
        bag
    };
    let bag = bag_closure();
    let eval = |cond: RuleCondition| evaluate_condition(&cond, &bag, None);

    assert_eq!(eval(RuleCondition::leaf("num", "eq", json!(5))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("num", "eq", json!(5.0000000001))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("num", "ne", json!(5))).unwrap(), false);
    assert_eq!(eval(RuleCondition::leaf("num", "lt", json!(5.1))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("num", "lte", json!(5))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("num", "gt", json!(5))).unwrap(), false);
    assert_eq!(eval(RuleCondition::leaf("num", "gte", json!(5))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("flag", "eq", json!(true))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("flag", "eq", json!(1))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("text", "eq", json!("hello"))).unwrap(), true);
    assert_eq!(eval(RuleCondition::leaf("numericText", "gt", json!(40))).unwrap(), true);
    // Unknown operator is an error; unknown metric means exists=false and every comparison fails
    assert_eq!(eval(RuleCondition::leaf("num", "wat", json!(1))).unwrap_err(), "unknown operator 'wat'");
    assert_eq!(eval(RuleCondition::leaf("missing", "eq", json!(1))).unwrap(), false);
    assert_eq!(eval(RuleCondition::leaf("missing", "ne", json!(1))).unwrap(), false);
    assert_eq!(eval(RuleCondition::leaf("missing", "exists", json!(true))).unwrap(), false);
    assert_eq!(eval(RuleCondition::leaf("num", "exists", json!(true))).unwrap(), true);
    // Aggregate leaf with no provider -> unavailable -> exists false, comparisons false
    let agg = RuleCondition {
        metric: Some("thermal.cpuPackageC".into()),
        op: Some("gte".into()),
        value: Some(json!(3)),
        aggregate: Some("countAbove".into()),
        aggregate_threshold: Some(95.0),
        over_seconds: Some(2592000),
        ..Default::default()
    };
    assert_eq!(eval(agg.clone()).unwrap(), false);
    let exists_agg = RuleCondition { op: Some("exists".into()), ..agg };
    assert_eq!(eval(exists_agg).unwrap(), false);

    // Combinators
    let all = RuleCondition::all(vec![
        RuleCondition::leaf("num", "gt", json!(1)),
        RuleCondition::leaf("num", "lt", json!(10)),
    ]);
    assert_eq!(eval(all).unwrap(), true);
    let any = RuleCondition::any(vec![
        RuleCondition::leaf("num", "lt", json!(1)),
        RuleCondition::leaf("num", "eq", json!(5)),
    ]);
    assert_eq!(eval(any).unwrap(), true);
    let not = RuleCondition::negate(RuleCondition::leaf("num", "lt", json!(1)));
    assert_eq!(eval(not).unwrap(), true);
}

#[test]
fn capturing_records_readings_including_unavailable_and_aggregate() {
    let mut bag = MetricBag::new();
    bag.insert("cpu.percent", 92.5);
    let mut readings = Vec::new();
    let cond = RuleCondition::all(vec![
        RuleCondition::leaf("cpu.percent", "gt", json!(90)),
        RuleCondition::leaf("mem.percent", "lt", json!(10)),
        RuleCondition::leaf("cpu.percent", "exists", json!(true)),
    ]);
    // Capturing stops at the first failing leaf (short-circuit, like the C# implementation).
    let ok = evaluate_condition_capturing(&cond, &bag, &mut readings, None).unwrap();
    assert!(!ok);
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0].metric, "cpu.percent");
    assert_eq!(readings[0].actual_value_text, "92.5");
    assert_eq!(readings[0].threshold_text, "90");
    assert_eq!(readings[1].metric, "mem.percent");
    assert_eq!(readings[1].actual_value_text, "(unavailable)");
    assert!(readings[1].was_unavailable);
    // exists leaf is not captured
    let mut bag2 = MetricBag::new();
    bag2.insert("num", 1.0);
    let mut r2 = Vec::new();
    evaluate_condition_capturing(&RuleCondition::exists("num"), &bag2, &mut r2, None).unwrap();
    assert!(r2.is_empty());

    // Aggregate reading
    let provider: AggregateFn = Arc::new(|metric, agg, over, threshold| {
        assert_eq!(metric, "thermal.cpuPackageC");
        assert_eq!(agg, "countAbove");
        assert_eq!(over, 2592000);
        assert_eq!(threshold, Some(95.0));
        Some(3.0)
    });
    let agg_cond = RuleCondition {
        metric: Some("thermal.cpuPackageC".into()),
        op: Some("gte".into()),
        value: Some(json!(3)),
        aggregate: Some("countAbove".into()),
        aggregate_threshold: Some(95.0),
        over_seconds: Some(2592000),
        ..Default::default()
    };
    let mut r3 = Vec::new();
    assert!(evaluate_condition_capturing(&agg_cond, &bag2, &mut r3, Some(&provider)).unwrap());
    assert_eq!(r3.len(), 1);
    assert_eq!(r3[0].metric, "thermal.cpuPackageC (countAbove)");
    assert_eq!(r3[0].actual_value_text, "3");
    assert_eq!(r3[0].threshold_text, "3");
    assert!(!r3[0].was_unavailable);
}

#[test]
fn templates_resolve_strictly_where_required() {
    let mut bag = MetricBag::new();
    bag.insert("disk.maxPercentUsed", 95.0);
    bag.insert("disk.maxPercentUsedLabel", "C:");
    bag.insert("flag", true);

    assert_eq!(
        resolve_template("{disk.maxPercentUsedLabel} is {disk.maxPercentUsed}% full", &bag),
        "C: is 95% full"
    );
    assert_eq!(
        resolve_template("unknown {no.such.key} kept", &bag),
        "unknown {no.such.key} kept"
    );
    assert_eq!(resolve_template("braces {} and {bad-key} stay", &bag), "braces {} and {bad-key} stay");
    assert_eq!(resolve_template("flag={flag}", &bag), "flag=true");
    assert_eq!(resolve_template("plain text", &bag), "plain text");

    assert_eq!(
        try_resolve_impact_text(Some("{disk.maxPercentUsed}% of {disk.maxPercentUsedLabel} used"), &bag).as_deref(),
        Some("95% of C: used")
    );
    assert_eq!(try_resolve_impact_text(Some("missing {nope}"), &bag), None);
    assert_eq!(
        try_resolve_impact_text(Some("partial {disk.maxPercentUsedLabel} {nope}"), &bag),
        None
    );
    assert_eq!(try_resolve_impact_text(None, &bag), None);
    assert_eq!(try_resolve_impact_text(Some("   "), &bag), None);
}

#[test]
fn summary_and_validation_of_conditions() {
    assert_eq!(
        summarize(&RuleCondition::all(vec![
            RuleCondition::leaf("a", "gte", json!(1)),
            RuleCondition::leaf("b", "lt", json!(2.5)),
        ])),
        "(a >= 1 AND b < 2.5)"
    );
    assert_eq!(
        summarize(&RuleCondition::any(vec![
            RuleCondition::leaf("a", "eq", json!("x")),
            RuleCondition::exists("b"),
        ])),
        "(a == x OR b exists)"
    );
    assert_eq!(
        summarize(&RuleCondition::negate(RuleCondition::leaf("a", "ne", json!(true)))),
        "NOT a != true"
    );
    assert_eq!(summarize(&RuleCondition::default()), "(empty condition)");
    assert_eq!(summarize(&RuleCondition::leaf("a", "wat", json!(1))), "a wat 1");

    assert_eq!(validate_condition(None).as_deref(), Some("missing condition"));
    assert_eq!(
        validate_condition(Some(&RuleCondition::all(vec![]))).as_deref(),
        Some("'all' has no child conditions")
    );
    assert_eq!(
        validate_condition(Some(&RuleCondition::any(vec![]))).as_deref(),
        Some("'any' has no child conditions")
    );
    assert_eq!(
        validate_condition(Some(&RuleCondition::default())).as_deref(),
        Some("leaf condition is missing metric/op")
    );
    assert_eq!(
        validate_condition(Some(&RuleCondition::leaf("a", "bad", json!(1)))).as_deref(),
        Some("unknown operator 'bad'")
    );
    assert_eq!(
        validate_condition(Some(&RuleCondition::leaf("a", "GTE", json!(1)))),
        None
    );
    assert_eq!(
        validate_condition(Some(&RuleCondition::all(vec![RuleCondition::leaf("a", "eq", json!(1))]))),
        None
    );
    // null child
    let null_child = RuleCondition {
        all: Some(vec![None]),
        ..Default::default()
    };
    assert_eq!(validate_condition(Some(&null_child)).as_deref(), Some("missing condition"));
}

#[test]
fn sustained_cpu_rule_requires_enough_history() {
    let fx = Fixture::new();
    let mut engine = fx.seeded_engine();
    let mut bag = built_in_bag();
    bag.insert("cpu.percent", 95.0);

    // No history at all -> could not check, not firing
    let result = engine.evaluate(&bag, &empty_unavailable());
    let cnc = result
        .could_not_check
        .iter()
        .find(|c| c.rule_id == "builtin.cpu.sustained-high")
        .unwrap();
    assert_eq!(cnc.unavailable_metrics, vec!["cpu.percent history for 30s".to_string()]);

    // 29 one-second samples: not enough for a 30s window
    engine.set_history(Some(HistorySnapshot {
        cpu: vec![95.0; 29],
        ram: vec![],
        disk: vec![],
        poll_interval_seconds: 1.0,
    }));
    let result = engine.evaluate(&bag, &empty_unavailable());
    let cnc = result
        .could_not_check
        .iter()
        .find(|c| c.rule_id == "builtin.cpu.sustained-high")
        .unwrap();
    // The live Health Check feed reports "<metric> history for <N>s" (C# Evaluate behavior).
    assert_eq!(cnc.unavailable_metrics[0], "cpu.percent history for 30s");
    // The rule-editor preview carries the detailed reason instead.
    let preview = engine.preview_all(&bag);
    let p = preview
        .iter()
        .find(|p| p.rule.rule.id == "builtin.cpu.sustained-high")
        .unwrap();
    assert!(!p.would_fire);
    assert_eq!(
        p.error.as_deref(),
        Some("not enough history yet for the 30s window")
    );

    // 30 samples all above threshold -> fires
    engine.set_history(Some(HistorySnapshot {
        cpu: vec![95.0; 30],
        ram: vec![],
        disk: vec![],
        poll_interval_seconds: 1.0,
    }));
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.cpu.sustained-high")));
    assert!(!result
        .could_not_check
        .iter()
        .any(|c| c.rule_id == "builtin.cpu.sustained-high"));

    // One recent sample below threshold -> not sustained, clean (not could-not-check)
    let mut cpu = vec![95.0; 29];
    cpu.push(80.0);
    engine.set_history(Some(HistorySnapshot {
        cpu,
        ram: vec![],
        disk: vec![],
        poll_interval_seconds: 1.0,
    }));
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.cpu.sustained-high")));
    assert!(!result
        .could_not_check
        .iter()
        .any(|c| c.rule_id == "builtin.cpu.sustained-high"));

    // Poll interval 2s -> only ceil(30/2)=15 samples needed
    engine.set_history(Some(HistorySnapshot {
        cpu: vec![95.0; 15],
        ram: vec![],
        disk: vec![],
        poll_interval_seconds: 2.0,
    }));
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.cpu.sustained-high")));

    // Window longer than the buffer can ever hold -> explains why it can't decide
    engine.set_history(Some(HistorySnapshot {
        cpu: vec![95.0; 60],
        ram: vec![],
        disk: vec![],
        poll_interval_seconds: 0.5, // needs 60 samples for 30s, that's ok; use 120s rule below
    }));
    fx.write(
        "long.json",
        &json!({"PackName":"long","Rules":[{"Id":"long.cpu","Title":"Long","SustainedForSeconds":120,
            "Condition":{"Metric":"cpu.percent","Op":"gt","Value":90}}]})
        .to_string(),
    );
    let mut engine2 = fx.engine();
    engine2.set_history(Some(HistorySnapshot {
        cpu: vec![95.0; 60],
        ram: vec![],
        disk: vec![],
        poll_interval_seconds: 0.5,
    }));
    let result = engine2.evaluate(&built_in_bag(), &empty_unavailable());
    let cnc = result.could_not_check.iter().find(|c| c.rule_id == "long.cpu").unwrap();
    // The live feed reports the generic history message; the detailed reason is on the preview.
    assert_eq!(cnc.unavailable_metrics[0], "cpu.percent history for 120s");
    let preview = engine2.preview_all(&built_in_bag());
    let p = preview.iter().find(|p| p.rule.rule.id == "long.cpu").unwrap();
    assert!(p.error.as_deref().unwrap().contains("longer than the 60-sample history"));
    assert!(!p.would_fire);
}

#[test]
fn sustained_rule_against_snapshot_is_undecided_when_passing() {
    let fx = Fixture::new();
    let engine = fx.seeded_engine();
    let mut bag = built_in_bag();
    bag.insert("cpu.percent", 95.0);
    let preview = engine.preview_all_against_snapshot(&bag);
    let sustained = preview
        .iter()
        .find(|p| p.rule.rule.id == "builtin.cpu.sustained-high")
        .unwrap();
    assert!(!sustained.would_fire);
    assert!(sustained
        .error
        .as_deref()
        .unwrap()
        .contains("saved snapshot has no history"));

    // A failing snapshot settles it immediately with no error.
    bag.insert("cpu.percent", 50.0);
    let preview = engine.preview_all_against_snapshot(&bag);
    let sustained = preview
        .iter()
        .find(|p| p.rule.rule.id == "builtin.cpu.sustained-high")
        .unwrap();
    assert!(!sustained.would_fire);
    assert!(sustained.error.is_none());
}

#[test]
fn sustained_rule_degrades_to_instantaneous_for_unsupported_shapes() {
    let fx = Fixture::new();
    fx.write(
        "deg.json",
        &json!({
            "PackName": "deg",
            "Rules": [
                {"Id":"combo","Title":"Combo","SustainedForSeconds":30,
                 "Condition":{"All":[
                    {"Metric":"cpu.percent","Op":"gt","Value":90},
                    {"Metric":"mem.percent","Op":"gt","Value":10}
                 ]}},
                {"Id":"nohist","Title":"No history","SustainedForSeconds":30,
                 "Condition":{"Metric":"mem.pageFilePercent","Op":"gt","Value":90}},
                {"Id":"existsrule","Title":"Exists","SustainedForSeconds":30,
                 "Condition":{"Metric":"cpu.percent","Op":"exists"}}
            ]
        })
        .to_string(),
    );
    let engine = fx.engine();
    let mut bag = MetricBag::new();
    bag.insert("cpu.percent", 95.0);
    bag.insert("mem.percent", 50.0);
    bag.insert("mem.pageFilePercent", 95.0);
    let result = engine.evaluate(&bag, &empty_unavailable());
    let ids: Vec<&str> = result.findings.iter().filter_map(|f| f.rule_id.as_deref()).collect();
    assert!(ids.contains(&"combo"));
    assert!(ids.contains(&"nohist"));
    assert!(ids.contains(&"existsrule"));
    assert!(result.could_not_check.is_empty());
}

#[test]
fn aggregate_rule_uses_health_history_provider() {
    let fx = Fixture::new();
    let now = Utc::now();
    let rows = parse_jsonl(&format!(
        r#"
{{"TimestampUtc":"{}","CpuPercent":10,"RamPercent":20,"CpuTempC":96}}
{{"TimestampUtc":"{}","CpuPercent":10,"RamPercent":20,"CpuTempC":97}}
{{"TimestampUtc":"{}","CpuPercent":10,"RamPercent":20,"CpuTempC":99}}
"#,
        (now - Duration::days(2)).to_rfc3339(),
        (now - Duration::days(1)).to_rfc3339(),
        (now - Duration::hours(1)).to_rfc3339()
    ));
    assert_eq!(rows.len(), 3, "test fixture rows must parse");
    let mut engine = fx.seeded_engine();
    let rows = Arc::new(rows);
    let rows_for_provider = rows.clone();
    engine.set_aggregate_provider(Some(Arc::new(move |metric, agg, over, threshold| {
        compute_aggregate(
            &rows_for_provider,
            metric,
            agg,
            over,
            threshold,
            Utc::now(),
        )
    })));

    let result = engine.evaluate(&built_in_bag(), &empty_unavailable());
    let issue = result
        .findings
        .iter()
        .find(|f| f.rule_id.as_deref() == Some("builtin.thermal.cpu-hot-repeated-days"))
        .expect("aggregate rule should fire for 3 hot days");
    assert_eq!(issue.condition_readings.len(), 1);
    assert_eq!(
        issue.condition_readings[0].metric,
        "thermal.cpuPackageC (countAbove)"
    );
    assert_eq!(issue.condition_readings[0].actual_value_text, "3");
    assert_eq!(issue.condition_readings[0].threshold_text, "3");

    // No provider -> aggregate leaf is unavailable -> rule does not fire
    let engine_no_provider = fx.seeded_engine();
    let result = engine_no_provider.evaluate(&built_in_bag(), &empty_unavailable());
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.thermal.cpu-hot-repeated-days")));
}

#[test]
fn preview_publishes_finding_keys_and_reports_disabled_rules() {
    let fx = Fixture::new();
    let mut engine = fx.seeded_engine();
    engine.set_override("builtin.disk.volume-full-critical", Some(false), None);
    let mut bag = built_in_bag();
    bag.insert("disk.maxPercentUsed", 99.0);
    bag.insert("system.rebootPending", true);
    let preview = engine.preview_all(&bag);
    let critical = preview
        .iter()
        .find(|p| p.rule.rule.id == "builtin.disk.volume-full-critical")
        .unwrap();
    assert!(!critical.would_fire);
    // A disabled rule's finding key stays false, so the composite rule doesn't fire either.
    let composite = preview
        .iter()
        .find(|p| p.rule.rule.id == "builtin.system.multiple-issues")
        .unwrap();
    assert!(!composite.would_fire);
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert!(!result
        .findings
        .iter()
        .any(|f| f.rule_id.as_deref() == Some("builtin.system.multiple-issues")));
}

#[test]
fn user_rule_editing_import_and_export() {
    let fx = Fixture::new();
    let mut engine = fx.seeded_engine();

    let rule = Rule {
        id: "user.custom".into(),
        title: "Custom high cpu".into(),
        body: "CPU at {cpu.percent}%".into(),
        severity: RuleSeverity::Low,
        confidence: 50,
        category: "CPU".into(),
        condition: RuleCondition::leaf("cpu.percent", "gt", json!(80)),
        ..Default::default()
    };
    engine.save_user_rule(rule.clone()).unwrap();
    assert!(fx.rules_dir.join("user-overrides.json").is_file());
    assert!(engine.rules().iter().any(|r| r.rule.id == "user.custom"));

    let mut bag = MetricBag::new();
    bag.insert("cpu.percent", 85.0);
    let result = engine.evaluate(&bag, &empty_unavailable());
    let issue = result.findings.iter().find(|f| f.rule_id.as_deref() == Some("user.custom")).unwrap();
    assert_eq!(issue.message, "CPU at 85%");
    assert_eq!(issue.confidence, 50);
    assert_eq!(issue.confidence_word(), "possible");

    // Updating the same rule id replaces it
    let mut updated = rule.clone();
    updated.title = "Updated title".into();
    engine.save_user_rule(updated).unwrap();
    let pack = engine.get_user_pack().unwrap();
    assert_eq!(pack.pack_name, "My rules");
    assert_eq!(pack.rules.len(), 1);
    assert_eq!(pack.rules[0].as_ref().unwrap().title, "Updated title");

    // Import tags provenance fields and merges
    let imported = Rule {
        id: "imported.rule".into(),
        title: "Imported".into(),
        condition: RuleCondition::leaf("cpu.percent", "gt", json!(90)),
        ..Default::default()
    };
    engine.import_rules(vec![imported], "community-pack.json").unwrap();
    let lr = engine.rules().iter().find(|r| r.rule.id == "imported.rule").unwrap();
    assert!(lr.rule.imported_from_file);
    assert_eq!(lr.rule.import_source_file_name.as_deref(), Some("community-pack.json"));
    assert_eq!(engine.get_user_pack().unwrap().rules.len(), 2);

    // Corrupt user file: save backs it up before overwriting; export refuses first.
    fs::write(fx.rules_dir.join("user-overrides.json"), "{broken").unwrap();
    assert!(engine.get_user_pack().is_err());
    engine.save_user_rule(rule.clone()).unwrap();
    let bak_count = fs::read_dir(&fx.rules_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
        .count();
    assert_eq!(bak_count, 1);
    assert_eq!(engine.get_user_pack().unwrap().rules.len(), 1);

    // parse_pack_file drops null entries
    let parsed = RulesEngine::parse_pack_file(
        r#"{"PackName":"p","Rules":[null,{"Id":"a","Condition":{"Metric":"cpu.percent","Op":"gt","Value":1}}]}"#,
    )
    .unwrap();
    assert_eq!(parsed.rules.len(), 1);
}

#[test]
fn custom_metrics_metric_bag_is_case_insensitive_and_json_roundtrips() {
    let mut bag = MetricBag::new();
    bag.insert("CPU.Percent", 12.5);
    bag.insert("Flag", true);
    assert_eq!(bag.get("cpu.percent"), Some(&json!(12.5)));
    assert!(bag.contains_key("FLAG"));
    assert_eq!(bag.get("missing"), None);
    assert_eq!(bag.len(), 2);
    let json_value = bag.to_json();
    assert_eq!(json_value["CPU.Percent"], json!(12.5));
    let restored = MetricBag::from_json(&json_value).unwrap();
    assert_eq!(restored.get("cpu.percent"), Some(&json!(12.5)));
    assert!(MetricBag::from_json(&json!([1, 2])).is_none());
}

#[test]
fn finding_rule_id_parsing() {
    assert_eq!(finding_rule_id("finding.abc.fired").as_deref(), Some("abc"));
    assert_eq!(finding_rule_id("FINDING.abc.FIRED").as_deref(), Some("abc"));
    assert_eq!(finding_rule_id("finding..fired"), None);
    assert_eq!(finding_rule_id("finding.abc.fired.extra"), None);
    assert_eq!(finding_rule_id("cpu.percent"), None);
}

#[test]
fn unknown_metrics_are_reported_but_disk_and_finding_prefixes_are_known() {
    let cond = RuleCondition::all(vec![
        RuleCondition::leaf("disk.c.percentUsed", "gt", json!(1)),
        RuleCondition::leaf("finding.foo.fired", "eq", json!(true)),
        RuleCondition::leaf("mystery.key", "gt", json!(1)),
    ]);
    let unknown = find_unknown_metrics(&cond);
    assert_eq!(unknown, vec!["mystery.key".to_string()]);
}

#[test]
fn missing_rules_directory_loads_empty_and_evaluation_is_safe() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = RulesEngine::new(
        dir.path().join("does-not-exist"),
        dir.path().join("settings"),
    );
    engine.load_packs();
    assert!(engine.rules().is_empty());
    assert!(engine.validation_results().is_empty());
    let result = engine.evaluate(&MetricBag::new(), &empty_unavailable());
    assert!(result.findings.is_empty());
    assert!(result.could_not_check.is_empty());
}

#[test]
fn body_falls_back_to_title_and_plain_english_uses_same_bag() {
    let fx = Fixture::new();
    fx.write(
        "fallback.json",
        &json!({
            "PackName": "fallback",
            "Rules": [{
                "Id": "x",
                "Title": "Title only at {cpu.percent}%",
                "Severity": "High",
                "Condition": {"Metric": "cpu.percent", "Op": "gt", "Value": 1}
            }]
        })
        .to_string(),
    );
    let engine = fx.engine();
    let mut bag = MetricBag::new();
    bag.insert("cpu.percent", 80.0);
    let result = engine.evaluate(&bag, &empty_unavailable());
    assert_eq!(result.findings[0].message, "Title only at 80%");
    assert_eq!(result.findings[0].plain_english_message, None);
    assert_eq!(result.findings[0].impact_text, None);
    assert_eq!(result.findings[0].counter_evidence, None);
    assert!(result.findings[0].is_critical);
}
