//! Background-health history store and its aggregate-over-history computations
//! (port of Services/BackgroundHealthStoreService.cs's row model + ComputeAggregate).

use chrono::{DateTime, Datelike, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub struct HealthHistoryRow {
    #[serde(alias = "timestampUtc")]
    pub timestamp_utc: DateTime<Utc>,
    #[serde(alias = "cpuPercent")]
    pub cpu_percent: f64,
    #[serde(alias = "ramPercent")]
    pub ram_percent: f64,
    #[serde(
        default,
        alias = "cpuTempC",
        deserialize_with = "crate::rules::model::null_default"
    )]
    pub cpu_temp_c: Option<f64>,
    #[serde(default, alias = "diskQueueLength")]
    pub disk_queue_length: f64,
    #[serde(default, alias = "diskLatencyMs")]
    pub disk_latency_ms: f64,
    #[serde(default, alias = "networkHasErrors")]
    pub network_has_errors: bool,
    #[serde(default, alias = "failedServiceCount")]
    pub failed_service_count: i64,
    #[serde(default, alias = "topProcessName")]
    pub top_process_name: Option<String>,
    #[serde(default, alias = "collectorCpuPercentEstimate")]
    pub collector_cpu_percent_estimate: f64,
    #[serde(default, alias = "collectorDurationMs")]
    pub collector_duration_ms: f64,
}

fn get_ci<'a>(obj: &'a serde_json::Map<String, Value>, name: &str) -> Option<&'a Value> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

impl HealthHistoryRow {
    /// Tolerant parser accepting either PascalCase or camelCase keys, matching
    /// System.Text.Json's case-insensitive read in the original.
    pub fn from_json_value(value: &Value) -> Option<Self> {
        let Value::Object(obj) = value else {
            return None;
        };
        let timestamp = get_ci(obj, "TimestampUtc")
            .and_then(|v| v.as_str())
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc))?;
        let num = |name: &str| {
            get_ci(obj, name)
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
        };
        Some(Self {
            timestamp_utc: timestamp,
            cpu_percent: num("CpuPercent"),
            ram_percent: num("RamPercent"),
            cpu_temp_c: get_ci(obj, "CpuTempC").and_then(|v| v.as_f64()),
            disk_queue_length: num("DiskQueueLength"),
            disk_latency_ms: num("DiskLatencyMs"),
            network_has_errors: get_ci(obj, "NetworkHasErrors")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            failed_service_count: get_ci(obj, "FailedServiceCount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0),
            top_process_name: get_ci(obj, "TopProcessName")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            collector_cpu_percent_estimate: num("CollectorCpuPercentEstimate"),
            collector_duration_ms: num("CollectorDurationMs"),
        })
    }
}

/// Parses JSONL rows, skipping unparseable lines (best-effort like the original).
pub fn parse_jsonl(text: &str) -> Vec<HealthHistoryRow> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| HealthHistoryRow::from_json_value(&v))
        })
        .collect()
}

/// Reads the compact metric keys the rules engine's Aggregate leaves know how to query.
pub fn metric_value(row: &HealthHistoryRow, metric: &str) -> Option<f64> {
    match metric.trim().to_ascii_lowercase().as_str() {
        "cpu.percent" => Some(row.cpu_percent),
        "mem.percent" => Some(row.ram_percent),
        "thermal.cpupackagec" => row.cpu_temp_c,
        "disk.queuelength" => Some(row.disk_queue_length),
        "disk.latencyms" => Some(row.disk_latency_ms),
        "services.failedcount" => Some(row.failed_service_count as f64),
        "network.haserrors" => Some(if row.network_has_errors { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// One of the four aggregates over rows in the trailing `over_seconds` window.
/// `countAbove` counts distinct UTC calendar days with at least one qualifying sample.
/// Returns None when there is no data in the window at all.
pub fn compute_aggregate(
    rows: &[HealthHistoryRow],
    metric: &str,
    aggregate: &str,
    over_seconds: i64,
    count_above_threshold: Option<f64>,
    now: DateTime<Utc>,
) -> Option<f64> {
    let since = now - Duration::seconds(over_seconds.max(1));
    let rows: Vec<&HealthHistoryRow> = rows.iter().filter(|r| r.timestamp_utc > since).collect();
    if rows.is_empty() {
        return None;
    }

    match aggregate.trim().to_ascii_lowercase().as_str() {
        "max" => rows
            .iter()
            .filter_map(|r| metric_value(r, metric))
            .fold(None, |acc, v| Some(acc.map_or(v, |a: f64| a.max(v)))),
        "mean" => {
            let values: Vec<f64> = rows
                .iter()
                .filter_map(|r| metric_value(r, metric))
                .collect();
            if values.is_empty() {
                None
            } else {
                Some(values.iter().sum::<f64>() / values.len() as f64)
            }
        }
        "p95" => {
            let mut sorted: Vec<f64> = rows
                .iter()
                .filter_map(|r| metric_value(r, metric))
                .collect();
            if sorted.is_empty() {
                return None;
            }
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let idx = (0.95 * sorted.len() as f64).ceil() as isize - 1;
            let idx = idx.clamp(0, sorted.len() as isize - 1) as usize;
            Some(sorted[idx])
        }
        "countabove" => {
            let threshold = count_above_threshold.unwrap_or(f64::MAX);
            let mut days: Vec<(i32, u32, u32)> = Vec::new();
            for row in rows {
                if metric_value(row, metric).is_some_and(|v| v > threshold) {
                    let d = row.timestamp_utc.date_naive();
                    let key = (d.year(), d.month(), d.day());
                    if !days.contains(&key) {
                        days.push(key);
                    }
                }
            }
            Some(days.len() as f64)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn row(ts: DateTime<Utc>, cpu: f64, ram: f64, temp: Option<f64>) -> HealthHistoryRow {
        HealthHistoryRow {
            timestamp_utc: ts,
            cpu_percent: cpu,
            ram_percent: ram,
            cpu_temp_c: temp,
            disk_queue_length: 1.5,
            disk_latency_ms: 12.0,
            network_has_errors: false,
            failed_service_count: 2,
            top_process_name: Some("app".into()),
            collector_cpu_percent_estimate: 0.1,
            collector_duration_ms: 3.0,
        }
    }

    #[test]
    fn parses_rows_tolerantly_and_skips_bad_lines() {
        let text = r#"
{"TimestampUtc":"2026-12-24T10:00:00Z","CpuPercent":12.5,"RamPercent":40,"CpuTempC":null,"DiskQueueLength":1,"DiskLatencyMs":2,"NetworkHasErrors":true,"FailedServiceCount":3}
{"timestampUtc":"2026-12-24T10:01:00Z","cpuPercent":20,"ramPercent":50}
not json
{"CpuPercent":1}
"#;
        let rows = parse_jsonl(text);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].cpu_percent, 12.5);
        assert_eq!(rows[0].cpu_temp_c, None);
        assert!(rows[0].network_has_errors);
        assert_eq!(rows[0].failed_service_count, 3);
        assert_eq!(rows[1].cpu_percent, 20.0);
        assert_eq!(rows[1].ram_percent, 50.0);
    }

    #[test]
    fn metric_values_cover_known_keys() {
        let r = row(Utc::now(), 10.0, 20.0, Some(55.0));
        assert_eq!(metric_value(&r, "cpu.percent"), Some(10.0));
        assert_eq!(metric_value(&r, "MEM.PERCENT"), Some(20.0));
        assert_eq!(metric_value(&r, "thermal.cpuPackageC"), Some(55.0));
        assert_eq!(metric_value(&r, "disk.queueLength"), Some(1.5));
        assert_eq!(metric_value(&r, "disk.latencyMs"), Some(12.0));
        assert_eq!(metric_value(&r, "services.failedCount"), Some(2.0));
        assert_eq!(metric_value(&r, "network.hasErrors"), Some(0.0));
        assert_eq!(metric_value(&r, "unknown"), None);
    }

    #[test]
    fn aggregates_only_consider_trailing_window() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let rows = vec![
            row(now - Duration::hours(100), 999.0, 0.0, Some(100.0)), // outside window
            row(now - Duration::hours(2), 10.0, 0.0, Some(50.0)),
            row(now - Duration::hours(1), 30.0, 0.0, Some(60.0)),
            row(now, 20.0, 0.0, Some(55.0)),
        ];
        assert_eq!(
            compute_aggregate(&rows, "cpu.percent", "max", 86400, None, now),
            Some(30.0)
        );
        assert_eq!(
            compute_aggregate(&rows, "cpu.percent", "mean", 86400, None, now),
            Some(20.0)
        );
        assert_eq!(
            compute_aggregate(&rows, "cpu.percent", "p95", 86400, None, now),
            Some(30.0)
        );
        assert_eq!(
            compute_aggregate(&rows, "thermal.cpuPackageC", "max", 86400, None, now),
            Some(60.0)
        );
    }

    #[test]
    fn empty_window_returns_none_never_a_fabricated_zero() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let rows = vec![row(now - Duration::days(10), 50.0, 0.0, Some(99.0))];
        for agg in ["max", "mean", "p95", "countAbove", "bogus"] {
            assert_eq!(
                compute_aggregate(&rows, "cpu.percent", agg, 600, Some(90.0), now),
                None,
                "aggregate {agg}"
            );
        }
        assert_eq!(
            compute_aggregate(&[], "cpu.percent", "max", 600, None, now),
            None
        );
    }

    #[test]
    fn count_above_counts_distinct_utc_days() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let rows = vec![
            row(Utc.with_ymd_and_hms(2026, 12, 20, 1, 0, 0).unwrap(), 0.0, 0.0, Some(96.0)),
            row(Utc.with_ymd_and_hms(2026, 12, 20, 5, 0, 0).unwrap(), 0.0, 0.0, Some(97.0)), // same day
            row(Utc.with_ymd_and_hms(2026, 12, 22, 5, 0, 0).unwrap(), 0.0, 0.0, Some(99.0)),
            row(Utc.with_ymd_and_hms(2026, 12, 23, 5, 0, 0).unwrap(), 0.0, 0.0, Some(95.0)), // not > 95
        ];
        let count = compute_aggregate(
            &rows,
            "thermal.cpuPackageC",
            "countAbove",
            30 * 86400,
            Some(95.0),
            now,
        );
        assert_eq!(count, Some(2.0));
    }

    #[test]
    fn count_above_without_threshold_counts_nothing() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let rows = vec![row(now, 100.0, 0.0, Some(1000.0))];
        assert_eq!(
            compute_aggregate(&rows, "cpu.percent", "countAbove", 600, None, now),
            Some(0.0)
        );
    }

    #[test]
    fn mean_ignores_rows_with_absent_metric() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let rows = vec![
            row(now - Duration::minutes(2), 0.0, 0.0, Some(40.0)),
            row(now - Duration::minutes(1), 0.0, 0.0, None),
            row(now, 0.0, 0.0, Some(60.0)),
        ];
        assert_eq!(
            compute_aggregate(&rows, "thermal.cpuPackageC", "mean", 600, None, now),
            Some(50.0)
        );
    }
}
