//! Recent Windows Event Log errors and warnings from the System and Application channels
//! via the wevtapi event log API. Records are rendered as XML and parsed into a small
//! struct for the Events, Stability, Troubleshoot and Windows Health views.

use chrono::{DateTime, Utc};
use serde::Serialize;
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::System::EventLog::{
    EvtClose, EvtNext, EvtQuery, EvtRender, EVT_HANDLE, EvtQueryChannelPath,
    EvtQueryReverseDirection, EvtRenderEventXml,
};

const ERROR_NO_MORE_ITEMS_HRESULT: i32 = 0x8007_0103u32 as i32;
const QUERY_CHANNELS: [&str; 2] = ["System", "Application"];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EventRecord {
    pub channel: String,
    pub provider: String,
    pub event_id: i64,
    /// Critical, Error, Warning, Information, Verbose.
    pub level: String,
    pub time_created: Option<DateTime<Utc>>,
    pub record_id: u64,
    /// Event data fields joined with " · ", shortened for display.
    pub summary: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct EventSnapshot {
    pub queried_at: Option<DateTime<Utc>>,
    pub lookback_hours: u32,
    pub records: Vec<EventRecord>,
    pub errors: Vec<String>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn attr_value<'a>(text: &'a str, attr: &str) -> Option<&'a str> {
    for quote in ['\'', '"'] {
        let key = format!("{attr}={quote}");
        if let Some(start) = text.find(&key) {
            let rest = &text[start + key.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(&rest[..end]);
            }
        }
    }
    None
}

fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let after_name = &xml[start + open.len()..];
    let gt = after_name.find('>')?;
    let rest = &after_name[gt + 1..];
    let end = rest.find(&close)?;
    Some(decode_entities(rest[..end].trim()))
}

fn extract_data_fields(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find("<Data") {
        rest = &rest[pos..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        let after = &rest[gt + 1..];
        let Some(end) = after.find("</Data>") else {
            break;
        };
        let value = decode_entities(after[..end].trim());
        if !value.is_empty() {
            out.push(value);
        }
        rest = &after[end + "</Data>".len()..];
    }
    out
}

/// Parses one EvtRender XML document into an [`EventRecord`].
pub fn parse_event_xml(channel: &str, xml: &str) -> EventRecord {
    let provider = xml
        .find("<Provider")
        .and_then(|i| attr_value(&xml[i + "<Provider".len()..], "Name"))
        .unwrap_or_default()
        .to_string();
    let event_id = tag_text(xml, "EventID")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let level_num = tag_text(xml, "Level")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let level = tmp_core::event_kb::fallback_severity(level_num)
        .as_str()
        .to_string();
    let time_created = xml
        .find("<TimeCreated")
        .and_then(|i| attr_value(&xml[i + "<TimeCreated".len()..], "SystemTime"))
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let record_id = tag_text(xml, "EventRecordID")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let fields = extract_data_fields(xml);
    let summary: String = fields.join(" · ").chars().take(200).collect();
    EventRecord {
        channel: channel.to_string(),
        provider,
        event_id,
        level,
        time_created,
        record_id,
        summary,
    }
}

fn render_event_xml(handle: EVT_HANDLE) -> Result<String, String> {
    let mut used = 0u32;
    let mut property_count = 0u32;
    let _ = unsafe {
        EvtRender(
            EVT_HANDLE(0),
            handle,
            EvtRenderEventXml.0,
            0,
            None,
            &mut used,
            &mut property_count,
        )
    };
    if used == 0 {
        return Err("EvtRender size probe returned 0".to_string());
    }
    let mut buf = vec![0u16; (used as usize).div_ceil(2) + 1];
    let mut used_again = 0u32;
    unsafe {
        EvtRender(
            EVT_HANDLE(0),
            handle,
            EvtRenderEventXml.0,
            (buf.len() * 2) as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut used_again,
            &mut property_count,
        )
    }
    .map_err(|e| format!("EvtRender failed: {e}"))?;
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Ok(String::from_utf16_lossy(&buf[..len]))
}

fn fetch_channel(
    result_set: EVT_HANDLE,
    channel: &str,
    max_records: usize,
) -> Result<Vec<EventRecord>, String> {
    let mut rows = Vec::new();
    let mut batch = [0isize; 32];
    while rows.len() < max_records {
        let mut returned = 0u32;
        match unsafe { EvtNext(result_set, &mut batch, 2000, 0, &mut returned) } {
            Ok(()) => {}
            Err(e) if e.code().0 == ERROR_NO_MORE_ITEMS_HRESULT => break,
            Err(e) => return Err(format!("EvtNext failed: {e}")),
        }
        if returned == 0 {
            break;
        }
        for &raw in batch.iter().take(returned as usize) {
            let handle = EVT_HANDLE(raw);
            if rows.len() < max_records {
                if let Ok(xml) = render_event_xml(handle) {
                    rows.push(parse_event_xml(channel, &xml));
                }
            }
            unsafe {
                let _ = EvtClose(handle);
            }
        }
    }
    Ok(rows)
}

fn query_channel(
    channel: &str,
    max_records: usize,
    lookback_hours: u32,
) -> Result<Vec<EventRecord>, String> {
    let path = wide(channel);
    let window_ms = u64::from(lookback_hours).saturating_mul(3_600_000);
    let query_text = format!(
        "*[System[(Level=1 or Level=2 or Level=3) and TimeCreated[timediff(@SystemTime) <= {window_ms}]]]"
    );
    let query = wide(&query_text);
    let flags = EvtQueryChannelPath.0 | EvtQueryReverseDirection.0;
    let result_set = unsafe {
        EvtQuery(
            EVT_HANDLE(0),
            PCWSTR(path.as_ptr()),
            PCWSTR(query.as_ptr()),
            flags,
        )
    }
    .map_err(|e| format!("EvtQuery failed: {e}"))?;
    let outcome = fetch_channel(result_set, channel, max_records);
    unsafe {
        let _ = EvtClose(result_set);
    }
    outcome
}

/// Queries recent Critical/Error/Warning events from the System and Application logs.
pub fn recent_events(max_per_channel: usize, lookback_hours: u32) -> EventSnapshot {
    let mut snapshot = EventSnapshot {
        queried_at: Some(Utc::now()),
        lookback_hours,
        records: Vec::new(),
        errors: Vec::new(),
    };
    for channel in QUERY_CHANNELS {
        match query_channel(channel, max_per_channel, lookback_hours) {
            Ok(mut rows) => snapshot.records.append(&mut rows),
            Err(e) => snapshot.errors.push(format!("{channel}: {e}")),
        }
    }
    snapshot.records.sort_by(|a, b| {
        b.time_created
            .cmp(&a.time_created)
            .then_with(|| b.record_id.cmp(&a.record_id))
    });
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_XML: &str = r#"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
        <System>
            <Provider Name='disk' Guid='{...}'/>
            <EventID Qualifiers='0'>153</EventID>
            <Version>0</Version>
            <Level>2</Level>
            <Task>0</Task>
            <TimeCreated SystemTime='2026-12-24T08:15:30.1234567Z'/>
            <EventRecordID>4242</EventRecordID>
            <Channel>System</Channel>
            <Computer>HOST</Computer>
        </System>
        <EventData>
            <Data Name='Device'>\Device\Harddisk0</Data>
            <Data Name='Status'>0x0000000A &amp; retry</Data>
        </EventData>
    </Event>"#;

    #[test]
    fn parses_event_xml_fields() {
        let record = parse_event_xml("System", SAMPLE_XML);
        assert_eq!(record.channel, "System");
        assert_eq!(record.provider, "disk");
        assert_eq!(record.event_id, 153);
        assert_eq!(record.level, "Error");
        assert_eq!(record.record_id, 4242);
        assert_eq!(record.time_created.unwrap().to_rfc3339(), "2026-12-24T08:15:30.123456700+00:00");
        assert_eq!(record.summary, "\\Device\\Harddisk0 · 0x0000000A & retry");
    }

    #[test]
    fn malformed_xml_degrades_to_defaults() {
        let record = parse_event_xml("Application", "<Event>broken");
        assert_eq!(record.channel, "Application");
        assert_eq!(record.provider, "");
        assert_eq!(record.event_id, 0);
        assert_eq!(record.level, "Information");
        assert!(record.time_created.is_none());
        assert_eq!(record.summary, "");
    }

    #[test]
    fn live_event_query_returns_a_snapshot() {
        let snap = recent_events(5, 24);
        assert!(snap.queried_at.is_some());
        assert_eq!(snap.lookback_hours, 24);
        assert!(snap.errors.is_empty(), "event log errors: {:?}", snap.errors);
        for record in &snap.records {
            assert!(matches!(
                record.level.as_str(),
                "Critical" | "Error" | "Warning" | "Information" | "Verbose"
            ));
            assert!(matches!(record.channel.as_str(), "System" | "Application"));
        }
    }
}
