//! Shared byte- and time-span-formatting helpers (port of Common/Formatting.cs).

use std::time::Duration;

const CAPACITY_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
const RATE_UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];

/// Formats a byte count as a capacity ("1.5 GB"). Returns "Unknown" for values <= 0.
pub fn format_bytes(bytes: f64) -> String {
    if bytes <= 0.0 {
        return "Unknown".to_string();
    }
    scale(bytes, &CAPACITY_UNITS)
}

/// Like [`format_bytes`] for a value that was actually measured: 0 is a real "0 B".
/// Only a negative or NaN value reads "Unknown".
pub fn format_bytes_measured(bytes: f64) -> String {
    if bytes < 0.0 || bytes.is_nan() {
        return "Unknown".to_string();
    }
    if bytes == 0.0 {
        return "0 B".to_string();
    }
    scale(bytes, &CAPACITY_UNITS)
}

/// Formats a bytes-per-second rate ("1.5 MB/s"). 0 is a normal value.
pub fn format_byte_rate(bytes_per_sec: f64) -> String {
    scale(bytes_per_sec.abs(), &RATE_UNITS)
}

fn scale(mut value: f64, units: &[&str]) -> String {
    let mut i = 0;
    while value >= 1024.0 && i < units.len() - 1 {
        value /= 1024.0;
        i += 1;
    }
    format!("{} {}", format_one_decimal(value), units[i])
}

/// Mirrors the C# "0.#" custom format: at most one decimal place, no trailing ".0".
pub fn format_one_decimal(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract().abs() < 1e-9 {
        format!("{}", rounded as i64)
    } else {
        format!("{:.1}", rounded)
    }
}

/// Age/uptime ladder floored at minutes: "3d 4h" / "5h 12m" / "42m".
pub fn format_span(span: Duration) -> String {
    let total_secs = span.as_secs();
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3600;
    let minutes = (total_secs % 3600) / 60;
    if days >= 1 {
        format!("{}d {}h", days, hours)
    } else if total_secs >= 3600 {
        format!("{}h {}m", total_secs / 3600, minutes)
    } else {
        format!("{}m", minutes)
    }
}

/// Hours-scale ladder: "26h 5m" / "42m 10s" (never rolls into days).
pub fn format_span_hours(span: Duration) -> String {
    let total_secs = span.as_secs();
    if total_secs >= 3600 {
        format!("{}h {}m", total_secs / 3600, (total_secs % 3600) / 60)
    } else {
        format!("{}m {}s", total_secs / 60, total_secs % 60)
    }
}

/// Minutes-scale ladder: "90m 5s" / "42s" (never rolls into hours).
pub fn format_span_minutes(span: Duration) -> String {
    let total_secs = span.as_secs();
    if total_secs >= 60 {
        format!("{}m {}s", total_secs / 60, total_secs % 60)
    } else {
        format!("{}s", total_secs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_capacity_ladder() {
        assert_eq!(format_bytes(0.0), "Unknown");
        assert_eq!(format_bytes(-5.0), "Unknown");
        assert_eq!(format_bytes(512.0), "512 B");
        assert_eq!(format_bytes(1024.0), "1 KB");
        assert_eq!(format_bytes(1536.0), "1.5 KB");
        assert_eq!(format_bytes(1024.0 * 1024.0 * 1024.0), "1 GB");
        assert_eq!(format_bytes(1024.0_f64.powi(5) * 4.0), "4096 TB");
    }

    #[test]
    fn bytes_measured_keeps_real_zero() {
        assert_eq!(format_bytes_measured(0.0), "0 B");
        assert_eq!(format_bytes_measured(2048.0), "2 KB");
        assert_eq!(format_bytes_measured(-1.0), "Unknown");
        assert_eq!(format_bytes_measured(f64::NAN), "Unknown");
    }

    #[test]
    fn byte_rate_handles_zero_and_negative() {
        assert_eq!(format_byte_rate(0.0), "0 B/s");
        assert_eq!(format_byte_rate(-2048.0), "2 KB/s");
        assert_eq!(format_byte_rate(1024.0 * 1024.0 * 3.5), "3.5 MB/s");
        assert_eq!(format_byte_rate(1024.0 * 1024.0 * 1024.0 * 2.0), "2 GB/s");
    }

    #[test]
    fn span_ladders() {
        assert_eq!(format_span(Duration::from_secs(0)), "0m");
        assert_eq!(format_span(Duration::from_secs(59)), "0m");
        assert_eq!(format_span(Duration::from_secs(42 * 60)), "42m");
        assert_eq!(format_span(Duration::from_secs(5 * 3600 + 12 * 60)), "5h 12m");
        assert_eq!(format_span(Duration::from_secs(3 * 86400 + 4 * 3600 + 59)), "3d 4h");

        assert_eq!(format_span_hours(Duration::from_secs(42 * 60 + 10)), "42m 10s");
        assert_eq!(format_span_hours(Duration::from_secs(26 * 3600 + 5 * 60)), "26h 5m");

        assert_eq!(format_span_minutes(Duration::from_secs(42)), "42s");
        assert_eq!(format_span_minutes(Duration::from_secs(90 * 60 + 5)), "90m 5s");
    }

    #[test]
    fn one_decimal_trims_trailing_zero() {
        assert_eq!(format_one_decimal(12.0), "12");
        assert_eq!(format_one_decimal(12.34), "12.3");
        assert_eq!(format_one_decimal(12.36), "12.4");
        assert_eq!(format_one_decimal(0.0), "0");
    }
}
