//! Markdown / HTML diagnostic report rendering (port of the Summary tab's one-click
//! Markdown/HTML reports: system inventory + live metrics + Health Check findings).

use chrono::{DateTime, Utc};
use tmp_core::formatting::{
    format_byte_rate, format_bytes_measured, format_span, format_span_hours,
};
use tmp_core::rules::{HealthIssue, RuleEvaluationResult, RuleSeverity};
use tmp_sys::sampler::LiveMetrics;
use tmp_sys::system::SystemSpecs;

pub struct ReportData<'a> {
    pub generated_at: DateTime<Utc>,
    pub specs: &'a SystemSpecs,
    pub metrics: &'a LiveMetrics,
    pub health: &'a RuleEvaluationResult,
    pub enabled_rules: usize,
    pub plain_english: bool,
}

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn severity_label(s: RuleSeverity) -> &'static str {
    match s {
        RuleSeverity::Info => "INFO",
        RuleSeverity::Low => "LOW",
        RuleSeverity::Medium => "MEDIUM",
        RuleSeverity::High => "HIGH",
    }
}

fn issue_display_message(issue: &HealthIssue, plain_english: bool) -> String {
    if plain_english {
        if let Some(p) = &issue.plain_english_message {
            return p.clone();
        }
    }
    issue.message.clone()
}

fn sorted_findings(health: &RuleEvaluationResult) -> Vec<&HealthIssue> {
    let mut findings: Vec<&HealthIssue> = health.findings.iter().collect();
    findings.sort_by_key(|a| std::cmp::Reverse(a.severity));
    findings
}

fn summary_rows(data: &ReportData) -> Vec<(String, String)> {
    let m = data.metrics;
    let s = data.specs;
    vec![
        ("Generated".into(), data.generated_at.to_rfc3339()),
        ("Host".into(), s.host_name.clone()),
        ("OS".into(), s.os.version_string()),
        ("CPU".into(), format!("{} ({} cores / {} threads)", s.cpu_name, s.cpu_physical_cores, s.cpu_logical_processors)),
        ("Memory".into(), format!("{} total, {} used ({:.1}%)", format_bytes_measured(s.total_memory_bytes as f64), format_bytes_measured(m.used_memory_bytes as f64), m.mem_percent)),
        ("Uptime".into(), format!("{} ({})", format_span(std::time::Duration::from_secs(s.uptime_seconds)), format_span_hours(std::time::Duration::from_secs(s.uptime_seconds)))),
        ("CPU load".into(), format!("{:.1}% at {:.2} GHz", m.cpu_percent, m.cpu_clock_ghz)),
        ("Network".into(), format!("{} down, {} up", format_byte_rate(m.network_receive_bps), format_byte_rate(m.network_send_bps))),
        ("Services failed to start".into(), m.services_failed_count.to_string()),
        ("Restart pending".into(), if m.reboot_pending { "yes".into() } else { "no".into() }),
        ("Processes".into(), m.processes.len().to_string()),
        ("Health check".into(), format!("{} checked, {} finding(s), {} suppressed, {} could not check", data.enabled_rules.saturating_sub(data.health.could_not_check.len()), data.health.findings.len(), data.health.suppressed.len(), data.health.could_not_check.len())),
    ]
}

pub fn render_markdown(data: &ReportData) -> String {
    let mut out = String::new();
    out.push_str("# Task Manager Plus — Diagnostic Report\n\n");
    for (label, value) in summary_rows(data) {
        out.push_str(&format!("- **{label}:** {}\n", value.replace('\n', " ")));
    }

    out.push_str("\n## Volumes\n\n");
    out.push_str("| Drive | Filesystem | Used | Free | Total | Dirty |\n");
    out.push_str("|---|---|---:|---:|---:|---|\n");
    for v in &data.specs.volumes {
        let dirty = match v.dirty {
            Some(true) => "dirty",
            Some(false) => "clean",
            None => "unknown",
        };
        out.push_str(&format!(
            "| {} | {} | {:.1}% | {} | {} | {} |\n",
            v.primary,
            v.file_system,
            v.percent_used,
            format_bytes_measured(v.available_bytes as f64),
            format_bytes_measured(v.total_bytes as f64),
            dirty
        ));
    }

    out.push_str("\n## Health Check\n\n");
    let findings = sorted_findings(data.health);
    if findings.is_empty() {
        out.push_str("No findings.\n");
    }
    for issue in findings {
        let title = issue.title.as_deref().unwrap_or("Finding");
        out.push_str(&format!(
            "### [{}] {} ({} · {}% confidence)\n\n",
            severity_label(issue.severity),
            title,
            issue.confidence_word(),
            issue.confidence
        ));
        out.push_str(&format!("{}\n\n", issue_display_message(issue, data.plain_english)));
        if let Some(impact) = &issue.impact_text {
            out.push_str(&format!("- **Impact:** {impact}\n"));
        }
        if let Some(counter) = &issue.counter_evidence {
            out.push_str(&format!("- **Could also be:** {counter}\n"));
        }
        if !issue.evidence.is_empty() {
            out.push_str("- **Evidence:** ");
            let parts: Vec<String> = issue
                .evidence
                .iter()
                .map(|e| format!("{} = {}", e.label, e.value))
                .collect();
            out.push_str(&parts.join("; "));
            out.push('\n');
        }
        if let Some(actions) = issue.action_ids.as_ref().filter(|a| !a.is_empty()) {
            out.push_str(&format!("- **Suggested actions:** {}\n", actions.join(", ")));
        }
        out.push('\n');
    }

    if !data.health.suppressed.is_empty() {
        out.push_str("## Suppressed findings\n\n");
        for issue in &data.health.suppressed {
            out.push_str(&format!(
                "- [{}] {}: {}\n",
                severity_label(issue.severity),
                issue.title.as_deref().unwrap_or("Finding"),
                issue_display_message(issue, data.plain_english)
            ));
        }
        out.push('\n');
    }

    if !data.health.could_not_check.is_empty() {
        out.push_str("## Could not check\n\n");
        for c in &data.health.could_not_check {
            out.push_str(&format!(
                "- **{}** (`{}`): needs {}\n",
                c.title,
                c.rule_id,
                c.unavailable_metrics.join(", ")
            ));
        }
    }
    out
}

pub fn render_html(data: &ReportData) -> String {
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">");
    out.push_str("<title>Task Manager Plus — Diagnostic Report</title>");
    out.push_str("<style>body{font-family:Segoe UI,system-ui,sans-serif;background:#17171a;color:#f2f2f3;margin:2rem;line-height:1.5}table{border-collapse:collapse}td,th{border:1px solid #33333a;padding:.35rem .6rem;text-align:left}.HIGH{color:#ff6e82}.MEDIUM{color:#f5b942}.LOW,.INFO{color:#8fa9cc}.muted{color:#a7a7ae}</style>");
    out.push_str("</head><body>\n");
    out.push_str("<h1>Task Manager Plus — Diagnostic Report</h1>\n<ul>\n");
    for (label, value) in summary_rows(data) {
        out.push_str(&format!(
            "<li><strong>{}</strong> {}</li>\n",
            escape_html(&label),
            escape_html(&value)
        ));
    }
    out.push_str("</ul>\n<h2>Volumes</h2>\n<table><thead><tr><th>Drive</th><th>Filesystem</th><th>Used</th><th>Free</th><th>Total</th><th>Dirty</th></tr></thead><tbody>\n");
    for v in &data.specs.volumes {
        let dirty = match v.dirty {
            Some(true) => "dirty",
            Some(false) => "clean",
            None => "unknown",
        };
        out.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{:.1}%</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            escape_html(&v.primary),
            escape_html(&v.file_system),
            v.percent_used,
            escape_html(&format_bytes_measured(v.available_bytes as f64)),
            escape_html(&format_bytes_measured(v.total_bytes as f64)),
            dirty
        ));
    }
    out.push_str("</tbody></table>\n<h2>Health Check</h2>\n");
    let findings = sorted_findings(data.health);
    if findings.is_empty() {
        out.push_str("<p>No findings.</p>\n");
    }
    for issue in findings {
        let level = severity_label(issue.severity);
        out.push_str(&format!(
            "<h3 class=\"{level}\">[{}] {} <span class=\"muted\">({} · {}% confidence)</span></h3>\n",
            level,
            escape_html(issue.title.as_deref().unwrap_or("Finding")),
            issue.confidence_word(),
            issue.confidence
        ));
        out.push_str(&format!(
            "<p>{}</p>\n",
            escape_html(&issue_display_message(issue, data.plain_english))
        ));
        if let Some(impact) = &issue.impact_text {
            out.push_str(&format!("<p><strong>Impact:</strong> {}</p>\n", escape_html(impact)));
        }
        if let Some(counter) = &issue.counter_evidence {
            out.push_str(&format!(
                "<p><strong>Could also be:</strong> {}</p>\n",
                escape_html(counter)
            ));
        }
        if !issue.evidence.is_empty() {
            let parts: Vec<String> = issue
                .evidence
                .iter()
                .map(|e| format!("{} = {}", e.label, e.value))
                .collect();
            out.push_str(&format!(
                "<p><strong>Evidence:</strong> {}</p>\n",
                escape_html(&parts.join("; "))
            ));
        }
    }
    if !data.health.suppressed.is_empty() {
        out.push_str("<h2>Suppressed findings</h2>\n<ul>\n");
        for issue in &data.health.suppressed {
            out.push_str(&format!(
                "<li class=\"{}\">[{}] {}: {}</li>\n",
                severity_label(issue.severity),
                severity_label(issue.severity),
                escape_html(issue.title.as_deref().unwrap_or("Finding")),
                escape_html(&issue_display_message(issue, data.plain_english))
            ));
        }
        out.push_str("</ul>\n");
    }
    if !data.health.could_not_check.is_empty() {
        out.push_str("<h2>Could not check</h2>\n<ul>\n");
        for c in &data.health.could_not_check {
            out.push_str(&format!(
                "<li><strong>{}</strong> ({}): needs {}</li>\n",
                escape_html(&c.title),
                escape_html(&c.rule_id),
                escape_html(&c.unavailable_metrics.join(", "))
            ));
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</body></html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmp_core::rules::{
        ConditionReading, CouldNotEvaluateInfo, EvidenceItem, RuleEvaluationResult,
    };

    fn sample_specs() -> SystemSpecs {
        SystemSpecs {
            host_name: "TEST-PC".into(),
            os: tmp_sys::system::OsInfo {
                product_name: "Windows 11 Pro".into(),
                display_version: "24H2".into(),
                build: "26100".into(),
                ubr: Some(1234),
                edition_id: "Professional".into(),
            },
            cpu_name: "Fake CPU <script>".into(),
            cpu_identifier: "FakeFamily".into(),
            cpu_rated_mhz: 3500,
            cpu_physical_cores: 8,
            cpu_logical_processors: 16,
            total_memory_bytes: 16 << 30,
            uptime_seconds: 90061,
            boot_time_unix: 0,
            volumes: vec![tmp_sys::system::VolumeInfo {
                primary: "C:".into(),
                mount_point: "C:\\".into(),
                file_system: "NTFS".into(),
                total_bytes: 100 << 30,
                available_bytes: 5 << 30,
                percent_used: 95.0,
                is_removable: false,
                dirty: Some(true),
            }],
        }
    }

    fn sample_metrics() -> LiveMetrics {
        let mut sampler = tmp_sys::sampler::Sampler::new();
        sampler.sample()
    }

    fn sample_health() -> RuleEvaluationResult {
        let mut r = RuleEvaluationResult::default();
        r.findings.push(HealthIssue {
            message: "C: is 98% full".into(),
            is_critical: true,
            rule_id: Some("builtin.disk.volume-full-critical".into()),
            title: Some("Disk critically full".into()),
            severity: RuleSeverity::High,
            confidence: 95,
            category: Some("Storage".into()),
            docs_url: None,
            group_key: None,
            plain_english_message: Some("Your C: drive is almost full <really>".into()),
            explainer_id: None,
            condition_readings: vec![ConditionReading::default()],
            evidence: vec![EvidenceItem {
                label: "disk.maxPercentUsed".into(),
                value: "98".into(),
            }],
            counter_evidence: Some("Big files & downloads".into()),
            impact_text: Some("98% of C: used".into()),
            action_ids: Some(vec!["storage.chkdsk-scan".into()]),
        });
        r.suppressed.push(HealthIssue {
            message: "suppressed message".into(),
            is_critical: false,
            rule_id: Some("x".into()),
            title: Some("Snoozed".into()),
            severity: RuleSeverity::Low,
            confidence: 40,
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
        });
        r.could_not_check.push(CouldNotEvaluateInfo {
            rule_id: "builtin.cpu.hot-warning".into(),
            title: "CPU running hot".into(),
            unavailable_metrics: vec!["thermal.cpuPackageC".into()],
        });
        r
    }

    #[test]
    fn markdown_report_contains_all_sections() {
        let specs = sample_specs();
        let metrics = sample_metrics();
        let health = sample_health();
        let data = ReportData {
            generated_at: Utc::now(),
            specs: &specs,
            metrics: &metrics,
            health: &health,
            enabled_rules: 17,
            plain_english: false,
        };
        let md = render_markdown(&data);
        assert!(md.starts_with("# Task Manager Plus"));
        for needle in [
            "**Host:** TEST-PC",
            "## Volumes",
            "| C: | NTFS | 95.0% | 5 GB | 100 GB | dirty |",
            "## Health Check",
            "### [HIGH] Disk critically full (likely · 95% confidence)",
            "C: is 98% full",
            "**Impact:** 98% of C: used",
            "**Could also be:** Big files & downloads",
            "**Evidence:** disk.maxPercentUsed = 98",
            "**Suggested actions:** storage.chkdsk-scan",
            "## Suppressed findings",
            "## Could not check",
            "thermal.cpuPackageC",
        ] {
            assert!(md.contains(needle), "missing {needle:?} in:\n{md}");
        }
        // Plain English mode swaps in the plain-English body when available.
        let data_plain = ReportData {
            plain_english: true,
            ..data
        };
        let md_plain = render_markdown(&data_plain);
        assert!(md_plain.contains("Your C: drive is almost full <really>"));
    }

    #[test]
    fn html_report_escapes_untrusted_text() {
        let specs = sample_specs();
        let metrics = sample_metrics();
        let health = sample_health();
        let data = ReportData {
            generated_at: Utc::now(),
            specs: &specs,
            metrics: &metrics,
            health: &health,
            enabled_rules: 17,
            plain_english: true,
        };
        let html = render_html(&data);
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<h1>Task Manager Plus"));
        assert!(html.contains("Fake CPU &lt;script&gt;"));
        assert!(html.contains("almost full &lt;really&gt;"));
        assert!(html.contains("Big files &amp; downloads"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("class=\"HIGH\""));
        assert!(html.contains("Snoozed"));
        assert!(html.contains("Could not check"));
    }

    #[test]
    fn escape_html_handles_all_special_characters() {
        assert_eq!(
            escape_html(r#"<a href="x" title='y'>&</a>"#),
            "&lt;a href=&quot;x&quot; title=&#39;y&#39;&gt;&amp;&lt;/a&gt;"
        );
    }

    #[test]
    fn empty_report_says_no_findings() {
        let specs = sample_specs();
        let metrics = sample_metrics();
        let health = RuleEvaluationResult::default();
        let data = ReportData {
            generated_at: Utc::now(),
            specs: &specs,
            metrics: &metrics,
            health: &health,
            enabled_rules: 0,
            plain_english: false,
        };
        assert!(render_markdown(&data).contains("No findings."));
        assert!(render_html(&data).contains("<p>No findings.</p>"));
    }
}
