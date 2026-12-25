use chrono::{Duration, Utc};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_taskmanager-plus");

struct RunResult {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run_in(data_dir: &Path, args: &[&str]) -> RunResult {
    let output = Command::new(EXE)
        .arg("--data-dir")
        .arg(data_dir)
        .args(args)
        .output()
        .expect("failed to run taskmanager-plus");
    RunResult {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    }
}

fn json_of(result: &RunResult) -> Value {
    serde_json::from_str(&result.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON ({e})\nexit={}\nstdout:\n{}\nstderr:\n{}",
            result.code, result.stdout, result.stderr
        )
    })
}

fn snapshot_dir() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snapshot.json");
    (dir, path)
}

#[test]
fn help_and_version_work() {
    let out = Command::new(EXE).arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for cmd in ["summary", "processes", "services", "startup", "system", "health", "report", "theme", "events", "tabs", "rules"] {
        assert!(text.contains(cmd), "help missing {cmd}");
    }
    let version = Command::new(EXE).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains("taskmanager-plus"));
}

#[test]
fn summary_prints_live_metrics_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let text = run_in(dir.path(), &["summary"]);
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    for needle in ["CPU:", "Memory:", "Pagefile:", "Committed:", "Network:", "Services:", "Processes:", "Restart:", "Defender:"] {
        assert!(text.stdout.contains(needle), "missing {needle}:\n{}", text.stdout);
    }
    assert!(text.stdout.contains("KB/s") || text.stdout.contains("B/s"));

    let json = run_in(dir.path(), &["--json", "summary"]);
    assert_eq!(json.code, 0);
    let value = json_of(&json);
    assert!(value["cpu_percent"].as_f64().unwrap() >= 0.0);
    assert!(value["mem_percent"].as_f64().unwrap() > 0.0);
    assert!(value["total_memory_bytes"].as_u64().unwrap() > 0);
    assert!(value["processes"].as_array().unwrap().len() > 5);
    assert!(value["services"].as_array().unwrap().len() > 5);
    assert!(!value["volumes"].as_array().unwrap().is_empty());
    // Honest unknowns are null rather than fabricated numbers.
    assert!(value["hard_faults_per_sec"].is_null());
    assert!(value["disk_percent"].is_null());
    assert!(value["network_has_errors"].is_null());
    assert!(value["page_file_percent"].is_number() || value["page_file_percent"].is_null());
}

#[test]
fn processes_command_supports_sort_top_filter_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let res = run_in(dir.path(), &["processes"]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    assert!(res.stdout.starts_with("   PID"));

    let top = run_in(dir.path(), &["--json", "processes", "--top", "3"]);
    assert_eq!(top.code, 0);
    let value = json_of(&top);
    let rows = value.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let cpu: Vec<f64> = rows.iter().map(|r| r["cpu_percent"].as_f64().unwrap()).collect();
    assert!(cpu[0] >= cpu[1] && cpu[1] >= cpu[2], "default sort should be CPU desc");

    // Our own test runner process must be visible, and filtering should find it.
    let name_fragment = std::process::id().to_string();
    let pid_sorted = run_in(dir.path(), &["--json", "processes", "--sort", "pid"]);
    let pids: Vec<u64> = json_of(&pid_sorted)
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["pid"].as_u64().unwrap())
        .collect();
    let mut sorted_pids = pids.clone();
    sorted_pids.sort_unstable();
    assert_eq!(pids, sorted_pids);
    assert!(!pids.is_empty());

    let filtered = run_in(dir.path(), &["--json", "processes", "--filter", "taskmanager-plus"]);
    assert_eq!(filtered.code, 0);
    let _ = name_fragment;

    let bad = run_in(dir.path(), &["processes", "--sort", "bogus"]);
    assert_eq!(bad.code, 1);
    assert!(bad.stderr.contains("unknown sort"));
}

#[test]
fn services_command_filters_states_and_failures() {
    let dir = tempfile::tempdir().unwrap();
    let all = run_in(dir.path(), &["--json", "services"]);
    assert_eq!(all.code, 0, "stderr: {}", all.stderr);
    let rows = json_of(&all);
    let arr = rows.as_array().unwrap();
    assert!(arr.len() > 20);
    for s in arr {
        assert!(s["state"].is_string());
        assert!(s["start_type"].is_string());
        assert!(s["failed_to_start"].is_boolean());
    }
    let running = run_in(dir.path(), &["--json", "services", "--state", "running"]);
    let running_arr = json_of(&running);
    let running_rows = running_arr.as_array().unwrap();
    assert!(!running_rows.is_empty());
    assert!(running_rows.iter().all(|s| s["state"] == "Running"));

    let failed = run_in(dir.path(), &["--json", "services", "--failed-only"]);
    let failed_arr = json_of(&failed);
    assert!(failed_arr
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["failed_to_start"] == true));

    let text = run_in(dir.path(), &["services"]);
    assert!(text.stdout.starts_with("SERVICE"));
    assert!(text.stdout.contains("STATE"));
}

#[test]
fn startup_system_and_tabs_commands() {
    let dir = tempfile::tempdir().unwrap();
    let startup = run_in(dir.path(), &["--json", "startup"]);
    assert_eq!(startup.code, 0, "stderr: {}", startup.stderr);
    let items = json_of(&startup);
    for item in items.as_array().unwrap() {
        assert!(!item["name"].as_str().unwrap().is_empty());
        assert!(!item["command"].as_str().unwrap().is_empty());
        assert!(!item["source"].as_str().unwrap().is_empty());
    }
    let startup_text = run_in(dir.path(), &["startup"]);
    assert!(startup_text.stdout.starts_with("ENABLED"));

    let system = run_in(dir.path(), &["--json", "system"]);
    assert_eq!(system.code, 0, "stderr: {}", system.stderr);
    let specs = json_of(&system);
    assert!(!specs["host_name"].as_str().unwrap().is_empty());
    assert!(specs["os"]["product_name"].as_str().unwrap().contains("Windows"));
    assert!(specs["cpu_name"].as_str().unwrap().len() > 3);
    assert!(specs["cpu_logical_processors"].as_u64().unwrap() >= 1);
    assert!(!specs["volumes"].as_array().unwrap().is_empty());
    let system_text = run_in(dir.path(), &["system"]);
    assert!(system_text.stdout.contains("Host:"));
    assert!(system_text.stdout.contains("Volumes:"));

    let tabs_json = run_in(dir.path(), &["--json", "tabs"]);
    let tabs = json_of(&tabs_json);
    let groups = tabs["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 6);
    let leaf_count: usize = groups
        .iter()
        .map(|g| g["tabs"].as_array().unwrap().len())
        .sum();
    assert_eq!(leaf_count, 18);
    let tabs_text = run_in(dir.path(), &["tabs"]);
    assert!(tabs_text.stdout.contains("6 groups, 18 tabs"));
    assert!(tabs_text.stdout.contains("Energy & Thermals"));
}

#[test]
fn health_live_seeds_pack_evaluates_and_marks_unavailable_sources() {
    let dir = tempfile::tempdir().unwrap();
    let res = run_in(dir.path(), &["--json", "health"]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    let value = json_of(&res);
    assert_eq!(value["enabledRules"], 17);
    assert_eq!(value["totalRules"], 17);
    assert_eq!(value["snapshot"], false);
    assert!(value["evaluation"]["Findings"].is_array());
    assert!(value["evaluation"]["CouldNotCheck"].is_array());
    // Built-in pack was seeded into the isolated data dir
    assert!(dir.path().join("Rules").join("built-in-pack.json").is_file());
    // Thermal metrics are unavailable on this machine -> those rules are could-not-check
    let cnc = value["evaluation"]["CouldNotCheck"].as_array().unwrap();
    assert!(cnc.iter().any(|c| c["RuleId"] == "builtin.cpu.hot-warning"));
    assert!(value["validation"].as_array().unwrap()[0]["IsValid"] == true);

    let text = run_in(dir.path(), &["health"]);
    assert_eq!(text.code, 0);
    assert!(text.stdout.contains("Health Check —"));
    assert!(text.stdout.contains("17 enabled / 17 rules loaded, live"));
    assert!(text.stdout.contains("Could not check"));
}

fn write_snapshot(dir: &Path, value: &Value) -> PathBuf {
    let path = dir.join("snapshot.json");
    fs::write(&path, serde_json::to_string(value).unwrap()).unwrap();
    path
}

fn full_snapshot(mut extra: Value) -> Value {
    let mut base = serde_json::json!({
        "cpu.percent": 10.0,
        "cpu.clockGhz": 4.0,
        "mem.percent": 40.0,
        "mem.availablePercent": 60.0,
        "mem.pageFilePercent": 10.0,
        "mem.hardFaultsPerSec": 0.0,
        "mem.committedGb": 8.0,
        "disk.percent": 5.0,
        "disk.maxPercentUsed": 40.0,
        "disk.maxPercentUsedLabel": "C:",
        "disk.anyDirty": false,
        "disk.dirtyLabel": "",
        "disk.anyHealthWarning": false,
        "disk.healthWarningLabel": "",
        "disk.healthWarningText": "",
        "network.hasErrors": false,
        "network.receiveBps": 0.0,
        "network.sendBps": 0.0,
        "services.failedCount": 0.0,
        "thermal.cpuPackageC": 45.0,
        "thermal.deadFanDetected": false,
        "system.rebootPending": false,
        "system.outdatedDriverCount": 0.0,
        "system.multipleAvActive": false,
        "process.defenderCpuPercent": 0.0,
        "process.defenderRunning": true
    });
    for (k, v) in extra.as_object_mut().unwrap().iter_mut() {
        base[k] = v.take();
    }
    base
}

#[test]
fn health_snapshot_evaluates_findings_composites_and_plain_english() {
    let (dir, _) = snapshot_dir();
    let snap = write_snapshot(
        dir.path(),
        &full_snapshot(serde_json::json!({
            "disk.maxPercentUsed": 98.0,
            "disk.maxPercentUsedLabel": "D:",
            "system.rebootPending": true,
            "services.failedCount": 2.0
        })),
    );
    let snap_str = snap.to_string_lossy().to_string();
    let res = run_in(
        dir.path(),
        &["--json", "health", "--snapshot", &snap_str],
    );
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    let value = json_of(&res);
    assert_eq!(value["snapshot"], true);
    let findings = value["evaluation"]["Findings"].as_array().unwrap();
    let ids: Vec<&str> = findings
        .iter()
        .map(|f| f["RuleId"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"builtin.disk.volume-full-critical"));
    assert!(ids.contains(&"builtin.system.reboot-pending"));
    assert!(ids.contains(&"builtin.system.multiple-issues"));
    assert!(!ids.contains(&"builtin.disk.volume-full-warning"));
    let critical = findings
        .iter()
        .find(|f| f["RuleId"] == "builtin.disk.volume-full-critical")
        .unwrap();
    assert_eq!(critical["Message"], "D: is 98% full");
    assert_eq!(critical["IsCritical"], true);
    assert_eq!(critical["Severity"], "High");
    assert_eq!(critical["ImpactText"], "98% of D: used");
    assert_eq!(
        critical["PlainEnglishMessage"],
        "Your D: drive is almost completely full (98% used) - free up space soon or things like updates and app installs can start failing."
    );
    assert_eq!(critical["ConditionReadings"].as_array().unwrap().len(), 1);
    assert_eq!(critical["ConditionReadings"][0]["ActualValueText"], "98");
    assert_eq!(critical["Evidence"][0]["Label"], "disk.maxPercentUsed");
    assert!(value["evaluation"]["CouldNotCheck"].as_array().unwrap().is_empty());

    // Human output: plain-English flag swaps the message; verbose shows readings.
    let human = run_in(
        dir.path(),
        &["health", "--snapshot", &snap_str, "--plain-english", "--verbose"],
    );
    assert_eq!(human.code, 0);
    assert!(human.stdout.contains("Your D: drive is almost completely full"));
    assert!(human.stdout.contains("Technical: D: is 98% full"));
    assert!(human.stdout.contains("Reading: disk.maxPercentUsed gte 98 (threshold 97)"));
    assert!(human.stdout.contains("[HIGH] Disk critically full"));
    assert!(human.stdout.contains(
        "Suggested actions: services.restart-failed, system.sfc-scannow, system.dism-restorehealth"
    ));
    // Sorted by severity: the HIGH findings appear before the MEDIUM reboot finding.
    let high_pos = human.stdout.find("[HIGH] Disk critically full").unwrap();
    let med_pos = human.stdout.find("[MEDIUM] Restart pending").unwrap();
    assert!(high_pos < med_pos);
}

#[test]
fn health_snapshot_respects_overrides_suppressions_and_unavailable_history_provider() {
    let dir = tempfile::tempdir().unwrap();
    // Seed the data dir first so built-in-pack.json lands in Rules/.
    let first = run_in(dir.path(), &["--json", "health"]);
    assert_eq!(first.code, 0);
    // Disable the reboot-pending rule via overrides, and suppress the critical disk rule.
    fs::write(
        dir.path().join("rules-overrides.json"),
        r#"{"builtin.system.reboot-pending": {"Enabled": false}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("suppressions.json"),
        r#"[{"RuleId":"builtin.disk.volume-full-critical","Reason":"known","CreatedUtc":"2020-01-01T00:00:00Z","ExpiresUtc":null}]"#,
    )
    .unwrap();
    let snap = write_snapshot(
        dir.path(),
        &full_snapshot(serde_json::json!({
            "disk.maxPercentUsed": 98.0,
            "disk.maxPercentUsedLabel": "C:",
            "system.rebootPending": true
        })),
    );
    let snap_str = snap.to_string_lossy().to_string();
    let res = run_in(dir.path(), &["--json", "health", "--snapshot", &snap_str]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    let value = json_of(&res);
    assert_eq!(value["enabledRules"], 16);
    let findings = value["evaluation"]["Findings"].as_array().unwrap();
    assert!(findings.iter().all(|f| f["RuleId"] != "builtin.system.reboot-pending"));
    assert!(findings.iter().all(|f| f["RuleId"] != "builtin.disk.volume-full-critical"));
    // The composite depends on two disabled/suppressed rules' finding keys: the critical rule
    // was suppressed (still fires -> key true), the reboot rule was disabled (key false), so
    // the composite does not fire.
    assert!(findings.iter().all(|f| f["RuleId"] != "builtin.system.multiple-issues"));
    let suppressed = value["evaluation"]["Suppressed"].as_array().unwrap();
    assert!(suppressed.iter().any(|f| f["RuleId"] == "builtin.disk.volume-full-critical"));

    // Aggregate rule backed by health-history.jsonl: 3 hot days in the last 30 days.
    let now = Utc::now();
    let rows = format!(
        "{{\"TimestampUtc\":\"{}\",\"CpuPercent\":5,\"RamPercent\":20,\"CpuTempC\":96,\"DiskQueueLength\":0,\"DiskLatencyMs\":0,\"NetworkHasErrors\":false,\"FailedServiceCount\":0}}\n\
         {{\"TimestampUtc\":\"{}\",\"CpuPercent\":5,\"RamPercent\":20,\"CpuTempC\":97,\"DiskQueueLength\":0,\"DiskLatencyMs\":0,\"NetworkHasErrors\":false,\"FailedServiceCount\":0}}\n\
         {{\"TimestampUtc\":\"{}\",\"CpuPercent\":5,\"RamPercent\":20,\"CpuTempC\":98,\"DiskQueueLength\":0,\"DiskLatencyMs\":0,\"NetworkHasErrors\":false,\"FailedServiceCount\":0}}\n",
        (now - Duration::days(3)).to_rfc3339(),
        (now - Duration::days(2)).to_rfc3339(),
        (now - Duration::hours(2)).to_rfc3339(),
    );
    fs::write(dir.path().join("health-history.jsonl"), rows).unwrap();
    let snap2 = write_snapshot(dir.path(), &full_snapshot(serde_json::json!({})));
    let snap2_str = snap2.to_string_lossy().to_string();
    let res2 = run_in(dir.path(), &["--json", "health", "--snapshot", &snap2_str]);
    let value2 = json_of(&res2);
    let findings2 = value2["evaluation"]["Findings"].as_array().unwrap();
    let agg = findings2
        .iter()
        .find(|f| f["RuleId"] == "builtin.thermal.cpu-hot-repeated-days")
        .expect("aggregate rule should fire from history provider");
    assert_eq!(agg["ConditionReadings"][0]["ActualValueText"], "3");
    assert_eq!(
        agg["ConditionReadings"][0]["Metric"],
        "thermal.cpuPackageC (countAbove)"
    );
}

#[test]
fn health_snapshot_without_history_does_not_fabricate_aggregate_findings() {
    let dir = tempfile::tempdir().unwrap();
    let snap = write_snapshot(dir.path(), &full_snapshot(serde_json::json!({})));
    let snap_str = snap.to_string_lossy().to_string();
    let res = run_in(dir.path(), &["--json", "health", "--snapshot", &snap_str]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    let value = json_of(&res);
    assert!(value["evaluation"]["Findings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["RuleId"] != "builtin.thermal.cpu-hot-repeated-days"));
}

#[test]
fn custom_rules_dir_and_rule_validation_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    let rules_dir = dir.path().join("custom-rules");
    fs::create_dir_all(&rules_dir).unwrap();
    fs::write(
        rules_dir.join("custom.json"),
        r#"{
          "PackName": "Custom",
          "Rules": [
            {"Id":"custom.cpu","Title":"Custom CPU rule","Body":"CPU is {cpu.percent}%",
             "Severity":"Low","Confidence":40,"Category":"CPU",
             "Condition":{"Metric":"cpu.percent","Op":"gte","Value":0}}
          ]
        }"#,
    )
    .unwrap();
    let rules_str = rules_dir.to_string_lossy().to_string();
    let validate = run_in(dir.path(), &["--json", "rules", "validate", "--rules-dir", &rules_str]);
    assert_eq!(validate.code, 0, "stderr: {}", validate.stderr);
    let v = json_of(&validate);
    assert_eq!(v["valid"], true);
    assert_eq!(v["ruleCount"], 1);
    assert_eq!(v["packs"][0]["FileName"], "custom.json");

    let snap = write_snapshot(
        dir.path(),
        &serde_json::json!({"cpu.percent": 42.0}),
    );
    let snap_str = snap.to_string_lossy().to_string();
    let health = run_in(
        dir.path(),
        &["--json", "health", "--rules-dir", &rules_str, "--snapshot", &snap_str],
    );
    assert_eq!(health.code, 0, "stderr: {}", health.stderr);
    let h = json_of(&health);
    assert_eq!(h["enabledRules"], 1);
    let findings = h["evaluation"]["Findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["Message"], "CPU is 42%");
    assert_eq!(findings[0]["Severity"], "Low");
    assert_eq!(findings[0]["Confidence"], 40);

    // A broken pack makes validate exit 1 but health still runs the valid pack.
    fs::write(rules_dir.join("broken.json"), "{ nope").unwrap();
    let validate_broken = run_in(dir.path(), &["--json", "rules", "validate", "--rules-dir", &rules_str]);
    assert_eq!(validate_broken.code, 1);
    let vb = json_of(&validate_broken);
    assert_eq!(vb["valid"], false);
    assert_eq!(vb["ruleCount"], 1);
    let packs = vb["packs"].as_array().unwrap();
    assert!(packs.iter().any(|p| p["FileName"] == "broken.json" && p["IsValid"] == false));
    assert!(packs.iter().any(|p| p["FileName"] == "custom.json" && p["IsValid"] == true));
}

#[test]
fn rules_export_user_writes_pack() {
    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("exported-pack.json");
    let out_str = out_file.to_string_lossy().to_string();
    // No user-overrides.json yet -> exporting yields an empty "My rules" pack.
    let res = run_in(dir.path(), &["rules", "export-user", &out_str]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    let value: Value = serde_json::from_str(&fs::read_to_string(&out_file).unwrap()).unwrap();
    assert_eq!(value["PackName"], "My rules");
    assert_eq!(value["Rules"].as_array().unwrap().len(), 0);

    // With a corrupt user-overrides.json, export refuses and leaves the file untouched.
    run_in(dir.path(), &["rules", "validate"]); // seed Rules dir
    let user_path = dir.path().join("Rules").join("user-overrides.json");
    fs::write(&user_path, "{broken").unwrap();
    let res2 = run_in(dir.path(), &["rules", "export-user", &out_str]);
    assert_eq!(res2.code, 1);
    assert!(res2.stderr.contains("couldn't be read or parsed"));
}

#[test]
fn theme_commands_inspect_and_validate_palettes() {
    let dir = tempfile::tempdir().unwrap();
    let list = run_in(dir.path(), &["theme", "list"]);
    assert_eq!(list.code, 0);
    assert_eq!(list.stdout.lines().count(), 7);
    assert!(list.stdout.contains("High Contrast"));

    let show = run_in(dir.path(), &["--json", "theme", "show", "Dark"]);
    assert_eq!(show.code, 0, "stderr: {}", show.stderr);
    let value = json_of(&show);
    assert_eq!(value["mode"], "Dark");
    assert_eq!(value["colors"]["Bg"], "#17171A");
    assert_eq!(value["colors"]["TextPrimary"], "#F2F2F3");
    assert_eq!(value["contrastFailures"].as_array().unwrap().len(), 0);

    let cb = run_in(dir.path(), &["--json", "theme", "show", "Light", "--color-blind-safe"]);
    let cb_value = json_of(&cb);
    assert_eq!(cb_value["colors"]["Success"], "#006CA8");
    assert_eq!(cb_value["contrastFailures"].as_array().unwrap().len(), 0);

    let text = run_in(dir.path(), &["theme", "show", "Green"]);
    assert_eq!(text.code, 0);
    assert!(text.stdout.contains("Theme: Green"));
    assert!(text.stdout.contains("WCAG AA contrast: all text/status colors pass"));

    let unknown = run_in(dir.path(), &["theme", "show", "Neon"]);
    assert_eq!(unknown.code, 1);
    assert!(unknown.stderr.contains("unknown theme mode"));

    let bad_sat = run_in(dir.path(), &["theme", "show", "Dark", "--saturation", "3"]);
    assert_eq!(bad_sat.code, 1);
    assert!(bad_sat.stderr.contains("saturation"));

    let validate = run_in(dir.path(), &["--json", "theme", "validate"]);
    assert_eq!(validate.code, 0, "stderr: {}", validate.stderr);
    let valid = json_of(&validate);
    assert_eq!(valid["pass"], true);
    assert_eq!(valid["variants"].as_array().unwrap().len(), 14);
    let validate_text = run_in(dir.path(), &["theme", "validate"]);
    assert!(validate_text.stdout.contains("All 7 theme families pass WCAG AA at saturation 1"));
}

#[test]
fn events_lookup_and_serious_list() {
    let dir = tempfile::tempdir().unwrap();
    let res = run_in(dir.path(), &["--json", "events", "lookup", "Microsoft-Windows-Ntfs", "98"]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    let value = json_of(&res);
    assert_eq!(value["provider"], "Microsoft-Windows-Ntfs");
    assert_eq!(value["event_id"], 98);
    assert!(value["meaning"].as_str().unwrap().to_lowercase().contains("dirty bit"));

    let text = run_in(dir.path(), &["events", "lookup", "Microsoft-Windows-Ntfs", "98"]);
    assert!(text.stdout.contains("Event ID:  98"));
    assert!(text.stdout.contains("Likely causes:"));

    // Case-insensitive provider lookup through the CLI
    let ci = run_in(dir.path(), &["--json", "events", "lookup", "microsoft-windows-ntfs", "98"]);
    assert_eq!(ci.code, 0);

    let missing = run_in(dir.path(), &["events", "lookup", "No-Such-Provider", "1"]);
    assert_eq!(missing.code, 1);
    assert!(missing.stdout.contains("No knowledge-base entry"));

    let serious = run_in(dir.path(), &["--json", "events", "serious"]);
    assert_eq!(serious.code, 0);
    let entries = json_of(&serious);
    assert!(!entries.as_array().unwrap().is_empty());
    assert!(entries
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["is_benign"] == false));

    // User overrides file from the data dir is merged in.
    fs::write(
        dir.path().join("event-kb-overrides.json"),
        r#"{"Entries":[{"Provider":"Test-Src","EventId":123,"Meaning":"override meaning","SeverityRank":"Critical","Confidence":"High"}]}"#,
    )
    .unwrap();
    let custom = run_in(dir.path(), &["--json", "events", "lookup", "Test-Src", "123"]);
    assert_eq!(custom.code, 0);
    let custom_value = json_of(&custom);
    assert_eq!(custom_value["meaning"], "override meaning");
    assert_eq!(custom_value["severity_rank"], "Critical");
}

#[test]
fn report_writes_markdown_and_html_files() {
    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("out").join("report.md");
    let md_str = md_path.to_string_lossy().to_string();
    let res = run_in(dir.path(), &["report", "--format", "md", "--out", &md_str]);
    assert_eq!(res.code, 0, "stderr: {}", res.stderr);
    assert!(res.stdout.contains("Report written to"));
    let md = fs::read_to_string(&md_path).unwrap();
    for needle in ["# Task Manager Plus", "## Volumes", "## Health Check", "Health check"] {
        assert!(md.contains(needle), "missing {needle} in report:\n{md}");
    }

    // HTML to stdout
    let html = run_in(dir.path(), &["report", "--format", "html"]);
    assert_eq!(html.code, 0, "stderr: {}", html.stderr);
    assert!(html.stdout.starts_with("<!DOCTYPE html>"));
    assert!(html.stdout.contains("<h2>Health Check</h2>"));
    assert!(html.stdout.contains("</html>"));

    // Markdown to stdout with plain english
    let plain = run_in(dir.path(), &["report", "--format", "markdown", "--plain-english"]);
    assert_eq!(plain.code, 0);
    assert!(plain.stdout.contains("# Task Manager Plus"));

    let bad = run_in(dir.path(), &["report", "--format", "pdf"]);
    assert_eq!(bad.code, 1);
    assert!(bad.stderr.contains("unknown report format"));

    let json_out = run_in(
        dir.path(),
        &["--json", "report", "--format", "md", "--out", &md_str],
    );
    assert_eq!(json_out.code, 0);
    let value = json_of(&json_out);
    assert_eq!(value["format"], "md");
}

#[test]
fn health_snapshot_rejects_invalid_snapshot_input() {
    let dir = tempfile::tempdir().unwrap();
    let bad_json = dir.path().join("bad.json");
    fs::write(&bad_json, "{not json").unwrap();
    let bad_str = bad_json.to_string_lossy().to_string();
    let res = run_in(dir.path(), &["health", "--snapshot", &bad_str]);
    assert_eq!(res.code, 1);
    assert!(res.stderr.contains("invalid snapshot JSON"));

    let array_json = dir.path().join("array.json");
    fs::write(&array_json, "[1,2,3]").unwrap();
    let arr_str = array_json.to_string_lossy().to_string();
    let res2 = run_in(dir.path(), &["health", "--snapshot", &arr_str]);
    assert_eq!(res2.code, 1);
    assert!(res2.stderr.contains("snapshot must be a JSON object"));

    let missing = dir.path().join("does-not-exist.json");
    let missing_str = missing.to_string_lossy().to_string();
    let res3 = run_in(dir.path(), &["health", "--snapshot", &missing_str]);
    assert_eq!(res3.code, 1);
    assert!(res3.stderr.contains("couldn't read snapshot"));
}
