mod report;

use chrono::Utc;
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use tmp_core::event_kb::EventKnowledgeBase;
use tmp_core::health_history::{compute_aggregate, parse_jsonl};
use tmp_core::paths::AppPaths;
use tmp_core::rules::{
    HealthIssue, MetricBag, RuleEvaluationResult, RuleSeverity, RuleValidationResult, RulesEngine,
};
use tmp_core::theme::{resolve_palette, validate_palette, THEME_MODES};
use tmp_sys::bag::build_metric_bag;
use tmp_sys::processes::{self, ProcessSort};
use tmp_sys::sampler::{self, LiveMetrics, Sampler};
use tmp_sys::services;
use tmp_sys::startup;
use tmp_sys::system;

#[derive(Parser, Debug)]
#[command(
    name = "taskmanager-plus",
    version,
    about = "Rust rebuild of Task Manager Plus: system diagnostics, Health Check rule engine and reports"
)]
struct Cli {
    /// Store settings next to the executable (portable mode)
    #[arg(long, global = true)]
    portable: bool,
    /// Emit machine-readable JSON
    #[arg(long, global = true)]
    json: bool,
    /// Override the settings directory (isolated runs / tests)
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Live CPU/memory/disk/network/services overview
    Summary,
    /// List running processes
    Processes {
        /// Sort by cpu, memory, name or pid
        #[arg(long, default_value = "cpu")]
        sort: String,
        /// Only show the first N rows
        #[arg(long)]
        top: Option<usize>,
        /// Only show processes whose name contains this text
        #[arg(long)]
        filter: Option<String>,
    },
    /// List Windows services
    Services {
        /// Filter by state (running, stopped, paused, ...)
        #[arg(long)]
        state: Option<String>,
        /// Only services that failed to start
        #[arg(long)]
        failed_only: bool,
    },
    /// List startup entries (Run keys + Startup folders)
    Startup,
    /// System inventory (OS, CPU, memory, volumes)
    System,
    /// Evaluate the Health Check rules against the live machine
    Health {
        /// Rules directory (defaults to <settings>/Rules, seeded with the built-in pack)
        #[arg(long)]
        rules_dir: Option<PathBuf>,
        /// Evaluate against a saved metric-bag JSON snapshot instead of the live machine
        #[arg(long)]
        snapshot: Option<PathBuf>,
        /// Prefer plain-English messaging when a rule provides it
        #[arg(long)]
        plain_english: bool,
        /// Show condition readings, evidence, docs links and suggested actions
        #[arg(long)]
        verbose: bool,
    },
    /// Render a Markdown or HTML diagnostic report
    Report {
        /// Output format: md or html
        #[arg(long, default_value = "md")]
        format: String,
        /// Write the report to this file instead of stdout
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        rules_dir: Option<PathBuf>,
        #[arg(long)]
        plain_english: bool,
    },
    /// Inspect theme palettes and WCAG contrast
    Theme {
        #[command(subcommand)]
        cmd: ThemeCommands,
    },
    /// Event ID knowledge base lookups
    Events {
        #[command(subcommand)]
        cmd: EventCommands,
    },
    /// Show the navigation tree (groups and tabs)
    Tabs,
    /// Rule pack utilities
    Rules {
        #[command(subcommand)]
        cmd: RulesCommands,
    },
}

#[derive(Subcommand, Debug)]
enum ThemeCommands {
    /// List theme families
    List,
    /// Show one family's resolved palette
    Show {
        mode: String,
        #[arg(long, default_value_t = 1.0)]
        saturation: f64,
        #[arg(long)]
        color_blind_safe: bool,
    },
    /// Validate WCAG AA contrast for every family
    Validate {
        #[arg(long, default_value_t = 1.0)]
        saturation: f64,
    },
}

#[derive(Subcommand, Debug)]
enum EventCommands {
    /// Look up a provider/event-id explanation
    Lookup { provider: String, event_id: i64 },
    /// List every known-bad ID ranked Error or Critical and not benign
    Serious,
}

#[derive(Subcommand, Debug)]
enum RulesCommands {
    /// Load every pack in the rules directory and print validation results
    Validate {
        #[arg(long)]
        rules_dir: Option<PathBuf>,
    },
    /// Write user-overrides.json (the user's own pack) to a file
    ExportUser {
        out: PathBuf,
        #[arg(long)]
        rules_dir: Option<PathBuf>,
    },
}

struct AppContext {
    paths: AppPaths,
    json: bool,
}

impl AppContext {
    fn settings_dir(&self) -> PathBuf {
        self.paths.settings_directory()
    }

    fn rules_dir(&self, explicit: Option<&Path>) -> (PathBuf, bool) {
        match explicit {
            Some(p) => (p.to_path_buf(), false),
            None => (self.settings_dir().join("Rules"), true),
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ctx = build_context(&cli);
    match run(&cli, &ctx) {
        Ok(code) => {
            if code == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(code as u8)
            }
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(1)
        }
    }
}

fn build_context(cli: &Cli) -> AppContext {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| exe_dir.join("AppData"));
    let mut args = vec!["taskmanager-plus".to_string()];
    if cli.portable {
        args.push("--portable".to_string());
    }
    let paths = AppPaths::with_settings_override(&args, exe_dir, appdata, cli.data_dir.clone());
    AppContext {
        paths,
        json: cli.json,
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

fn run(cli: &Cli, ctx: &AppContext) -> Result<i32, String> {
    match &cli.command {
        Commands::Summary => cmd_summary(ctx),
        Commands::Processes { sort, top, filter } => cmd_processes(ctx, sort, *top, filter.as_deref()),
        Commands::Services {
            state,
            failed_only,
        } => cmd_services(ctx, state.as_deref(), *failed_only),
        Commands::Startup => cmd_startup(ctx),
        Commands::System => cmd_system(ctx),
        Commands::Health {
            rules_dir,
            snapshot,
            plain_english,
            verbose,
        } => cmd_health(
            ctx,
            rules_dir.as_deref(),
            snapshot.as_deref(),
            *plain_english,
            *verbose,
        ),
        Commands::Report {
            format,
            out,
            rules_dir,
            plain_english,
        } => cmd_report(
            ctx,
            format,
            out.as_deref(),
            rules_dir.as_deref(),
            *plain_english,
        ),
        Commands::Theme { cmd } => cmd_theme(ctx, cmd),
        Commands::Events { cmd } => cmd_events(ctx, cmd),
        Commands::Tabs => cmd_tabs(ctx),
        Commands::Rules { cmd } => cmd_rules(ctx, cmd),
    }
}

// ---------------------------------------------------------------------------------------------
// Live tabs
// ---------------------------------------------------------------------------------------------

fn cmd_summary(ctx: &AppContext) -> Result<i32, String> {
    let mut sampler = Sampler::new();
    let metrics = sampler.sample();
    if ctx.json {
        print_json(&metrics)?;
    } else {
        print!("{}", sampler::format_summary_text(&metrics));
    }
    Ok(0)
}

fn cmd_processes(
    ctx: &AppContext,
    sort: &str,
    top: Option<usize>,
    filter: Option<&str>,
) -> Result<i32, String> {
    let sort = match sort.to_ascii_lowercase().as_str() {
        "cpu" => ProcessSort::Cpu,
        "mem" | "memory" => ProcessSort::Memory,
        "name" => ProcessSort::Name,
        "pid" => ProcessSort::Pid,
        other => {
            return Err(format!(
                "unknown sort '{other}' (expected cpu, memory, name or pid)"
            ))
        }
    };
    let mut sampler = Sampler::new();
    let metrics = sampler.sample();
    let mut rows = metrics.processes;
    if let Some(needle) = filter {
        let needle = needle.to_ascii_lowercase();
        rows.retain(|r| r.name.to_ascii_lowercase().contains(&needle));
    }
    processes::sort_processes(&mut rows, sort);
    if let Some(n) = top {
        rows.truncate(n);
    }
    if ctx.json {
        print_json(&rows)?;
    } else {
        print!("{}", processes::format_table(&rows));
    }
    Ok(0)
}

fn cmd_services(ctx: &AppContext, state: Option<&str>, failed_only: bool) -> Result<i32, String> {
    let rows = services::list_services()?;
    let filtered = services::filter_services(&rows, state, failed_only);
    if ctx.json {
        print_json(&filtered)?;
    } else {
        print!("{}", services::format_table(&filtered));
    }
    Ok(0)
}

fn cmd_startup(ctx: &AppContext) -> Result<i32, String> {
    let items = startup::list_startup_items();
    if ctx.json {
        print_json(&items)?;
    } else {
        print!("{}", startup::format_table(&items));
    }
    Ok(0)
}

fn cmd_system(ctx: &AppContext) -> Result<i32, String> {
    let specs = system::system_specs();
    if ctx.json {
        print_json(&specs)?;
    } else {
        print!("{}", system::format_specs_text(&specs));
    }
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// Health Check
// ---------------------------------------------------------------------------------------------

struct HealthOutput {
    evaluation: RuleEvaluationResult,
    validation: Vec<RuleValidationResult>,
    enabled_rules: usize,
    total_rules: usize,
    snapshot: bool,
}

fn settings_rules_engine(
    ctx: &AppContext,
    rules_dir_arg: Option<&Path>,
) -> Result<(RulesEngine, Vec<RuleValidationResult>), String> {
    let (rules_dir, is_default) = ctx.rules_dir(rules_dir_arg);
    if is_default {
        RulesEngine::seed_built_in_pack(&rules_dir)
            .map_err(|e| format!("couldn't seed built-in pack: {e}"))?;
    }
    let mut engine = RulesEngine::new(rules_dir, ctx.settings_dir());
    engine.load_packs();
    let validation = engine.validation_results().to_vec();
    Ok((engine, validation))
}

fn wire_history(engine: &mut RulesEngine, settings_dir: &Path) {
    let history_path = settings_dir.join("health-history.jsonl");
    if let Ok(text) = fs::read_to_string(&history_path) {
        let rows = Arc::new(parse_jsonl(&text));
        if !rows.is_empty() {
            let rows_for_provider = rows.clone();
            engine.set_aggregate_provider(Some(Arc::new(
                move |metric, agg, over, threshold| {
                    compute_aggregate(&rows_for_provider, metric, agg, over, threshold, Utc::now())
                },
            )));
        }
    }
}

fn load_live_bag() -> (MetricBag, HashSet<String>, LiveMetrics) {
    let mut sampler = Sampler::new();
    let metrics = sampler.sample();
    let (bag, unavailable) = build_metric_bag(&metrics);
    (bag, unavailable, metrics)
}

fn evaluate_health(
    ctx: &AppContext,
    rules_dir: Option<&Path>,
    snapshot: Option<&Path>,
) -> Result<(HealthOutput, Option<LiveMetrics>), String> {
    let (mut engine, validation) = settings_rules_engine(ctx, rules_dir)?;
    wire_history(&mut engine, &ctx.settings_dir());

    let enabled_rules = engine.rules().iter().filter(|r| r.enabled).count();
    let total_rules = engine.rules().len();

    let (bag, unavailable, metrics) = match snapshot {
        Some(path) => {
            let text = fs::read_to_string(path)
                .map_err(|e| format!("couldn't read snapshot {}: {e}", path.display()))?;
            let value: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| format!("invalid snapshot JSON: {e}"))?;
            let bag = MetricBag::from_json(&value)
                .ok_or_else(|| "snapshot must be a JSON object of metric keys to values".to_string())?;
            (bag, HashSet::new(), None)
        }
        None => {
            let (bag, unavailable, metrics) = load_live_bag();
            (bag, unavailable, Some(metrics))
        }
    };

    let evaluation = engine.evaluate(&bag, &unavailable);
    Ok((
        HealthOutput {
            evaluation,
            validation,
            enabled_rules,
            total_rules,
            snapshot: snapshot.is_some(),
        },
        metrics,
    ))
}

fn sorted_findings(health: &RuleEvaluationResult) -> Vec<&HealthIssue> {
    let mut findings: Vec<&HealthIssue> = health.findings.iter().collect();
    findings.sort_by_key(|a| std::cmp::Reverse(a.severity));
    findings
}

fn severity_label(s: RuleSeverity) -> &'static str {
    match s {
        RuleSeverity::Info => "INFO",
        RuleSeverity::Low => "LOW",
        RuleSeverity::Medium => "MEDIUM",
        RuleSeverity::High => "HIGH",
    }
}

fn issue_text(issue: &HealthIssue, plain_english: bool) -> &str {
    if plain_english {
        if let Some(p) = issue.plain_english_message.as_deref() {
            return p;
        }
    }
    &issue.message
}

fn print_health_output(out: &HealthOutput, plain_english: bool, verbose: bool) {
    for vr in &out.validation {
        for w in &vr.warnings {
            eprintln!("warning ({}): {w}", vr.file_name);
        }
    }
    let checked = out
        .enabled_rules
        .saturating_sub(out.evaluation.could_not_check.len());
    println!(
        "Health Check — {} checked, {} finding(s), {} suppressed, {} could not check ({} enabled / {} rules loaded{})",
        checked,
        out.evaluation.findings.len(),
        out.evaluation.suppressed.len(),
        out.evaluation.could_not_check.len(),
        out.enabled_rules,
        out.total_rules,
        if out.snapshot { ", snapshot" } else { ", live" }
    );

    let findings = sorted_findings(&out.evaluation);
    if findings.is_empty() {
        println!("\nNo findings.");
    }
    for issue in findings {
        println!(
            "\n[{}] {} ({} · {}% confidence)",
            severity_label(issue.severity),
            issue.title.as_deref().unwrap_or("Finding"),
            issue.confidence_word(),
            issue.confidence
        );
        println!("  {}", issue_text(issue, plain_english));
        if plain_english && issue.plain_english_message.is_some() {
            println!("  Technical: {}", issue.message);
        }
        if let Some(impact) = &issue.impact_text {
            println!("  Impact: {impact}");
        }
        if let Some(counter) = &issue.counter_evidence {
            println!("  Could also be: {counter}");
        }
        if !issue.evidence.is_empty() {
            let parts: Vec<String> = issue
                .evidence
                .iter()
                .map(|e| format!("{} = {}", e.label, e.value))
                .collect();
            println!("  Evidence: {}", parts.join("; "));
        }
        if verbose {
            for r in &issue.condition_readings {
                println!(
                    "  Reading: {} {} {} (threshold {}){}",
                    r.metric,
                    r.op,
                    r.actual_value_text,
                    r.threshold_text,
                    if r.was_unavailable { " [unavailable]" } else { "" }
                );
            }
            if let Some(docs) = &issue.docs_url {
                println!("  Docs: {docs}");
            }
            if let Some(explainer) = &issue.explainer_id {
                println!("  Explainer: {explainer}");
            }
        }
        if let Some(actions) = issue.action_ids.as_ref().filter(|a| !a.is_empty()) {
            println!("  Suggested actions: {}", actions.join(", "));
        }
    }

    if !out.evaluation.suppressed.is_empty() {
        println!("\nSuppressed ({}):", out.evaluation.suppressed.len());
        for issue in &out.evaluation.suppressed {
            println!(
                "  - [{}] {}: {}",
                severity_label(issue.severity),
                issue.title.as_deref().unwrap_or("Finding"),
                issue_text(issue, plain_english)
            );
        }
    }

    if !out.evaluation.could_not_check.is_empty() {
        println!("\nCould not check ({}):", out.evaluation.could_not_check.len());
        for c in &out.evaluation.could_not_check {
            println!(
                "  - {} ({}): {}",
                c.title,
                c.rule_id,
                c.unavailable_metrics.join(", ")
            );
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthJson<'a> {
    evaluation: &'a RuleEvaluationResult,
    validation: &'a [RuleValidationResult],
    enabled_rules: usize,
    total_rules: usize,
    snapshot: bool,
}

fn cmd_health(
    ctx: &AppContext,
    rules_dir: Option<&Path>,
    snapshot: Option<&Path>,
    plain_english: bool,
    verbose: bool,
) -> Result<i32, String> {
    let (out, _metrics) = evaluate_health(ctx, rules_dir, snapshot)?;
    if ctx.json {
        print_json(&HealthJson {
            evaluation: &out.evaluation,
            validation: &out.validation,
            enabled_rules: out.enabled_rules,
            total_rules: out.total_rules,
            snapshot: out.snapshot,
        })?;
    } else {
        print_health_output(&out, plain_english, verbose);
    }
    Ok(0)
}

fn cmd_report(
    ctx: &AppContext,
    format: &str,
    out: Option<&Path>,
    rules_dir: Option<&Path>,
    plain_english: bool,
) -> Result<i32, String> {
    let (health, metrics) = evaluate_health(ctx, rules_dir, None)?;
    let metrics = metrics.expect("live health evaluation returns metrics");
    let specs = system::system_specs();
    let data = report::ReportData {
        generated_at: Utc::now(),
        specs: &specs,
        metrics: &metrics,
        health: &health.evaluation,
        enabled_rules: health.enabled_rules,
        plain_english,
    };
    let rendered = match format.to_ascii_lowercase().as_str() {
        "md" | "markdown" => report::render_markdown(&data),
        "html" | "htm" => report::render_html(&data),
        other => return Err(format!("unknown report format '{other}' (expected md or html)")),
    };
    match out {
        Some(path) => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            fs::write(path, &rendered)
                .map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
            if !ctx.json {
                println!("Report written to {}", path.display());
            } else {
                print_json(&serde_json::json!({"out": path.display().to_string(), "format": format}))?;
            }
        }
        None => print!("{rendered}"),
    }
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------------------------------

fn cmd_theme(ctx: &AppContext, cmd: &ThemeCommands) -> Result<i32, String> {
    match cmd {
        ThemeCommands::List => {
            if ctx.json {
                print_json(&serde_json::json!({"themes": THEME_MODES}))?;
            } else {
                for mode in THEME_MODES {
                    println!("{mode}");
                }
            }
            Ok(0)
        }
        ThemeCommands::Show {
            mode,
            saturation,
            color_blind_safe,
        } => {
            if !(0.0..=2.0).contains(saturation) {
                return Err("saturation must be between 0 and 2".to_string());
            }
            let palette = resolve_palette(mode, *saturation, *color_blind_safe).ok_or_else(|| {
                format!(
                    "unknown theme mode '{mode}' (expected one of: {})",
                    THEME_MODES.join(", ")
                )
            })?;
            let failures = validate_palette(&palette);
            if ctx.json {
                let value = serde_json::json!({
                    "mode": mode,
                    "saturation": saturation,
                    "colorBlindSafeAlerts": color_blind_safe,
                    "colors": {
                        "Bg": palette.bg.to_hex(),
                        "BgPanel": palette.bg_panel.to_hex(),
                        "BgElevated": palette.bg_elevated.to_hex(),
                        "BgHover": palette.bg_hover.to_hex(),
                        "Border": palette.border.to_hex(),
                        "BorderSubtle": palette.border_subtle.to_hex(),
                        "TextPrimary": palette.text_primary.to_hex(),
                        "TextSecondary": palette.text_secondary.to_hex(),
                        "TextTertiary": palette.text_tertiary.to_hex(),
                        "Success": palette.success.to_hex(),
                        "Warning": palette.warning.to_hex(),
                        "Danger": palette.danger.to_hex(),
                        "DangerHover": palette.danger_hover.to_hex(),
                        "DangerMuted": palette.danger_muted.to_hex(),
                    },
                    "contrastFailures": failures,
                });
                print_json(&value)?;
            } else {
                println!("Theme: {mode} (saturation {saturation}, color-blind-safe alerts: {color_blind_safe})");
                for (name, color) in [
                    ("Bg", palette.bg),
                    ("BgPanel", palette.bg_panel),
                    ("BgElevated", palette.bg_elevated),
                    ("BgHover", palette.bg_hover),
                    ("Border", palette.border),
                    ("BorderSubtle", palette.border_subtle),
                    ("TextPrimary", palette.text_primary),
                    ("TextSecondary", palette.text_secondary),
                    ("TextTertiary", palette.text_tertiary),
                    ("Success", palette.success),
                    ("Warning", palette.warning),
                    ("Danger", palette.danger),
                    ("DangerHover", palette.danger_hover),
                    ("DangerMuted", palette.danger_muted),
                ] {
                    println!("  {name:<14} {}", color.to_hex());
                }
                if failures.is_empty() {
                    println!("  WCAG AA contrast: all text/status colors pass");
                } else {
                    for f in &failures {
                        println!(
                            "  WCAG AA FAIL: {} on {} = {:.2}:1",
                            f.foreground, f.background, f.ratio
                        );
                    }
                }
            }
            Ok(0)
        }
        ThemeCommands::Validate { saturation } => {
            let mut all_failures = Vec::new();
            let mut report = Vec::new();
            for mode in THEME_MODES {
                for cb in [false, true] {
                    let palette = resolve_palette(mode, *saturation, cb).unwrap();
                    let failures = validate_palette(&palette);
                    report.push(serde_json::json!({
                        "mode": mode,
                        "colorBlindSafeAlerts": cb,
                        "pass": failures.is_empty(),
                        "failures": failures,
                    }));
                    for f in failures {
                        all_failures.push(format!("{mode} (color-blind={cb}): {} on {} = {:.2}:1", f.foreground, f.background, f.ratio));
                    }
                }
            }
            if ctx.json {
                print_json(&serde_json::json!({
                    "saturation": saturation,
                    "pass": all_failures.is_empty(),
                    "variants": report,
                }))?;
            } else if all_failures.is_empty() {
                println!(
                    "All {} theme families pass WCAG AA at saturation {} (normal and color-blind-safe alert sets).",
                    THEME_MODES.len(),
                    saturation
                );
            } else {
                for f in &all_failures {
                    println!("FAIL {f}");
                }
            }
            Ok(if all_failures.is_empty() { 0 } else { 1 })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Events knowledge base
// ---------------------------------------------------------------------------------------------

fn cmd_events(ctx: &AppContext, cmd: &EventCommands) -> Result<i32, String> {
    let overrides_path = ctx.settings_dir().join("event-kb-overrides.json");
    let kb = EventKnowledgeBase::load(Some(&overrides_path));
    if let Some(err) = &kb.overrides_load_error {
        eprintln!("warning: event-kb-overrides.json failed to load: {err}");
    }
    match cmd {
        EventCommands::Lookup { provider, event_id } => match kb.lookup(Some(provider), *event_id) {
            Some(entry) => {
                if ctx.json {
                    print_json(entry)?;
                } else {
                    println!("Provider:  {}", entry.provider);
                    println!("Event ID:  {}", entry.event_id);
                    println!("Meaning:   {}", entry.meaning);
                    println!(
                        "Severity:  {} (confidence: {}){}",
                        entry.severity_rank.as_str(),
                        entry.confidence.as_str(),
                        if entry.is_benign { ", benign" } else { "" }
                    );
                    if !entry.likely_causes.is_empty() {
                        println!("Likely causes:");
                        for cause in &entry.likely_causes {
                            println!("  - {cause}");
                        }
                    }
                    if !entry.next_step.is_empty() {
                        println!("Next step: {}", entry.next_step);
                    }
                    println!("Action:    {}", entry.action_kind.as_str());
                }
                Ok(0)
            }
            None => {
                if ctx.json {
                    print_json(&serde_json::json!({"found": false, "provider": provider, "eventId": event_id}))?;
                } else {
                    println!("No knowledge-base entry for {provider}|{event_id}");
                }
                Ok(1)
            }
        },
        EventCommands::Serious => {
            let entries: Vec<_> = kb
                .serious_flagged_ids()
                .into_iter()
                .filter_map(|(provider, id)| kb.lookup(Some(&provider), id).cloned())
                .collect();
            if ctx.json {
                print_json(&entries)?;
            } else {
                for e in &entries {
                    println!("{:<40} {:>6}  {}", e.provider, e.event_id, e.meaning);
                }
            }
            Ok(0)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tabs navigation tree
// ---------------------------------------------------------------------------------------------

struct TabGroup {
    group: &'static str,
    leaves: &'static [&'static str],
}

const TAB_TREE: &[TabGroup] = &[
    TabGroup {
        group: "Summary",
        leaves: &["Summary"],
    },
    TabGroup {
        group: "Hardware",
        leaves: &["CPU", "Memory", "Storage", "Network", "GPU", "Energy & Thermals"],
    },
    TabGroup {
        group: "Activity",
        leaves: &["Processes", "Services", "Startup"],
    },
    TabGroup {
        group: "System",
        leaves: &["System", "Devices & Drivers", "Windows Health"],
    },
    TabGroup {
        group: "Diagnostics",
        leaves: &["Troubleshoot", "Responsiveness", "Stability", "Events"],
    },
    TabGroup {
        group: "Security",
        leaves: &["Security"],
    },
];

fn cmd_tabs(ctx: &AppContext) -> Result<i32, String> {
    if ctx.json {
        let groups: Vec<_> = TAB_TREE
            .iter()
            .map(|g| serde_json::json!({"group": g.group, "tabs": g.leaves}))
            .collect();
        print_json(&serde_json::json!({"groups": groups}))?;
    } else {
        for g in TAB_TREE {
            println!("{}:", g.group);
            for leaf in g.leaves {
                println!("  - {leaf}");
            }
        }
        let leaf_count: usize = TAB_TREE.iter().map(|g| g.leaves.len()).sum();
        println!("\n{} groups, {} tabs", TAB_TREE.len(), leaf_count);
    }
    Ok(0)
}

// ---------------------------------------------------------------------------------------------
// Rule pack utilities
// ---------------------------------------------------------------------------------------------

fn cmd_rules(ctx: &AppContext, cmd: &RulesCommands) -> Result<i32, String> {
    match cmd {
        RulesCommands::Validate { rules_dir } => {
            let (engine, validation) = settings_rules_engine(ctx, rules_dir.as_deref())?;
            let all_valid = validation.iter().all(|v| v.is_valid);
            if ctx.json {
                print_json(&serde_json::json!({
                    "valid": all_valid,
                    "ruleCount": engine.rules().len(),
                    "packs": validation,
                }))?;
            } else {
                for vr in &validation {
                    println!(
                        "{}: {} ({} rules){}",
                        vr.file_name,
                        if vr.is_valid { "OK" } else { "INVALID" },
                        vr.rule_count,
                        if vr.warnings.is_empty() { String::new() } else { format!(" — {} warning(s)", vr.warnings.len()) }
                    );
                    for w in &vr.warnings {
                        println!("  warning: {w}");
                    }
                }
                println!(
                    "\n{} rules loaded from {} pack file(s) — {}",
                    engine.rules().len(),
                    validation.len(),
                    if all_valid { "all packs valid" } else { "some packs invalid" }
                );
            }
            Ok(if all_valid { 0 } else { 1 })
        }
        RulesCommands::ExportUser { out, rules_dir } => {
            let (engine, _) = settings_rules_engine(ctx, rules_dir.as_deref())?;
            let pack = engine.get_user_pack()?;
            let json = serde_json::to_string_pretty(&pack).map_err(|e| e.to_string())?;
            if let Some(parent) = out.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            fs::write(out, &json).map_err(|e| format!("couldn't write {}: {e}", out.display()))?;
            if ctx.json {
                print_json(&serde_json::json!({"out": out.display().to_string(), "rules": pack.rules.len()}))?;
            } else {
                println!("Exported {} user rule(s) to {}", pack.rules.len(), out.display());
            }
            Ok(0)
        }
    }
}
