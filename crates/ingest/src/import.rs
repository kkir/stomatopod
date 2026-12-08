//! File import: CSV and NDJSON into metric points or events.
//!
//! CSV comes in two shapes, told apart by the header:
//!
//! * **Long**: has `name` and `value` columns. One point per row; every other
//!   column (except the timestamp) becomes a tag.
//!   `timestamp,name,value,host` → `cpu` on host `a`.
//! * **Wide**: no `name`/`value` columns. Every non-timestamp column is a
//!   metric named after its header; empty cells are skipped. This is the
//!   usual shape for device logs: `time,temp_c,pressure_kpa`.
//!
//! The timestamp column is the first header named `timestamp`, `time`, `ts`,
//! `datetime` or `date` (case-insensitive).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ulid::Ulid;

use stomatopod_core::domain::metric::MetricPoint;

use crate::{
    handler::ServerEventPayload,
    metrics::{parse_timestamp_str, payload_to_point, MetricPayload, RowError},
};

/// Upper bound on rows in one import request.
pub const MAX_IMPORT_ROWS: usize = 2_000_000;

const TIME_HEADERS: [&str; 5] = ["timestamp", "time", "ts", "datetime", "date"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    Csv,
    Ndjson,
}

impl ImportFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "csv" => Some(Self::Csv),
            "ndjson" | "jsonl" | "json" => Some(Self::Ndjson),
            _ => None,
        }
    }

    /// Guess from a `Content-Type` header value.
    pub fn from_content_type(ct: &str) -> Option<Self> {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("csv") {
            Some(Self::Csv)
        } else if ct.contains("ndjson") || ct.contains("jsonl") || ct.contains("json") {
            Some(Self::Ndjson)
        } else {
            None
        }
    }
}

fn err(row: usize, message: impl Into<String>) -> RowError {
    RowError {
        row,
        message: message.into(),
    }
}

/// Parse a CSV file into metric points. `extra_tags` are added to every
/// point (for example `device=pump-7` for a whole log file). Row numbers in
/// errors are 1-based file lines, the header being line 1.
pub fn parse_metrics_csv(
    source_id: Ulid,
    data: &[u8],
    extra_tags: &BTreeMap<String, String>,
) -> Result<Vec<MetricPoint>, RowError> {
    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(false)
        .from_reader(data);
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| err(1, format!("bad header: {e}")))?
        .iter()
        .map(|h| h.to_string())
        .collect();
    let lower: Vec<String> = headers.iter().map(|h| h.to_ascii_lowercase()).collect();
    let ts_idx = lower
        .iter()
        .position(|h| TIME_HEADERS.contains(&h.as_str()))
        .ok_or_else(|| {
            err(
                1,
                "no timestamp column (timestamp, time, ts, datetime or date)",
            )
        })?;
    let name_idx = lower.iter().position(|h| h == "name");
    let value_idx = lower.iter().position(|h| h == "value");
    let long = name_idx.is_some() && value_idx.is_some();

    let mut points = Vec::new();
    for (i, record) in rdr.records().enumerate() {
        let line = i + 2;
        if points.len() >= MAX_IMPORT_ROWS {
            return Err(err(line, format!("more than {MAX_IMPORT_ROWS} points")));
        }
        let record = record.map_err(|e| err(line, e.to_string()))?;
        let ts_raw = record.get(ts_idx).unwrap_or("");
        let timestamp: DateTime<Utc> = parse_timestamp_str(ts_raw)
            .ok_or_else(|| err(line, format!("unreadable timestamp {ts_raw:?}")))?;

        if long {
            let (ni, vi) = (name_idx.unwrap(), value_idx.unwrap());
            let value_raw = record.get(vi).unwrap_or("");
            if value_raw.is_empty() {
                continue;
            }
            let value: f64 = value_raw
                .parse()
                .map_err(|_| err(line, format!("value {value_raw:?} is not a number")))?;
            let mut tags = extra_tags.clone();
            for (j, h) in headers.iter().enumerate() {
                if j == ts_idx || j == ni || j == vi {
                    continue;
                }
                if let Some(v) = record.get(j).filter(|v| !v.is_empty()) {
                    tags.insert(h.clone(), v.to_string());
                }
            }
            let p = MetricPoint {
                source_id,
                name: record.get(ni).unwrap_or("").to_string(),
                timestamp,
                value,
                tags,
            };
            p.validate().map_err(|e| err(line, e.to_string()))?;
            points.push(p);
        } else {
            for (j, h) in headers.iter().enumerate() {
                if j == ts_idx {
                    continue;
                }
                let raw = record.get(j).unwrap_or("");
                if raw.is_empty() {
                    continue;
                }
                let value: f64 = raw
                    .parse()
                    .map_err(|_| err(line, format!("column {h:?}: {raw:?} is not a number")))?;
                let p = MetricPoint {
                    source_id,
                    name: h.clone(),
                    timestamp,
                    value,
                    tags: extra_tags.clone(),
                };
                p.validate()
                    .map_err(|e| err(line, format!("column {h:?}: {e}")))?;
                points.push(p);
            }
        }
    }
    Ok(points)
}

fn ndjson_lines(data: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    data.split(|b| *b == b'\n')
        .enumerate()
        .map(|(i, l)| (i + 1, l.strip_suffix(b"\r").unwrap_or(l)))
        .filter(|(_, l)| l.iter().any(|b| !b.is_ascii_whitespace()))
}

/// Parse NDJSON (one metric object per line, same shape as the JSON API).
/// Lines without a timestamp get `now`. Errors carry 1-based line numbers.
pub fn parse_metrics_ndjson(
    source_id: Ulid,
    data: &[u8],
    extra_tags: &BTreeMap<String, String>,
    now: DateTime<Utc>,
) -> Result<Vec<MetricPoint>, RowError> {
    let mut points = Vec::new();
    for (line, raw) in ndjson_lines(data) {
        if points.len() >= MAX_IMPORT_ROWS {
            return Err(err(line, format!("more than {MAX_IMPORT_ROWS} points")));
        }
        let mut payload: MetricPayload =
            serde_json::from_slice(raw).map_err(|e| err(line, e.to_string()))?;
        for (k, v) in extra_tags {
            payload
                .tags
                .entry(k.clone())
                .or_insert_with(|| serde_json::Value::String(v.clone()));
        }
        points.push(payload_to_point(source_id, payload, now).map_err(|m| err(line, m))?);
    }
    Ok(points)
}

/// Parse NDJSON events (one server-event object per line).
pub fn parse_events_ndjson(data: &[u8]) -> Result<Vec<ServerEventPayload>, RowError> {
    let mut events = Vec::new();
    for (line, raw) in ndjson_lines(data) {
        if events.len() >= MAX_IMPORT_ROWS {
            return Err(err(line, format!("more than {MAX_IMPORT_ROWS} events")));
        }
        let e: ServerEventPayload =
            serde_json::from_slice(raw).map_err(|e| err(line, e.to_string()))?;
        if e.name.trim().is_empty() {
            return Err(err(line, "event name is empty"));
        }
        events.push(e);
    }
    Ok(events)
}

/// Parse `key:value` or `key=value` pairs (query string `tag=` params).
pub fn parse_tag_pairs(raw: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for pair in raw {
        let (k, v) = pair
            .split_once(':')
            .or_else(|| pair.split_once('='))
            .ok_or_else(|| format!("tag {pair:?} must look like key:value"))?;
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() {
            return Err(format!("tag {pair:?} has an empty key"));
        }
        out.insert(k.to_string(), v.to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn t(h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, h, m, 0).unwrap()
    }

    #[test]
    fn wide_csv_makes_one_point_per_cell() {
        let csv = b"time,temp_c,pressure_kpa\n2026-12-01T08:00:00Z,21.5,101.2\n2026-12-01T08:01:00Z,,101.4\n";
        let tags = BTreeMap::from([("device".to_string(), "pump-7".to_string())]);
        let pts = parse_metrics_csv(Ulid::new(), csv, &tags).unwrap();
        assert_eq!(pts.len(), 3, "empty cell skipped");
        assert_eq!(pts[0].name, "temp_c");
        assert_eq!(pts[0].timestamp, t(8, 0));
        assert_eq!(pts[2].value, 101.4);
        assert_eq!(
            pts[2].tags.get("device").map(String::as_str),
            Some("pump-7")
        );
    }

    #[test]
    fn date_column_with_bare_days() {
        // `date` is an accepted timestamp header, so its usual values must
        // parse too (they used to fail as unreadable timestamps).
        let csv = b"date,rainfall_mm\n2026-12-01,4.2\n2026-12-02,0\n";
        let pts = parse_metrics_csv(Ulid::new(), csv, &BTreeMap::new()).unwrap();
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].timestamp, t(0, 0));
        assert_eq!(pts[1].timestamp, t(0, 0) + chrono::Duration::days(1));
    }

    #[test]
    fn long_csv_turns_extra_columns_into_tags() {
        let csv = b"timestamp,name,value,host\n1796112000,cpu,0.5,a\n1796112060000,cpu,0.7,b\n";
        let pts = parse_metrics_csv(Ulid::new(), csv, &BTreeMap::new()).unwrap();
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].timestamp, t(8, 0));
        assert_eq!(pts[1].timestamp, t(8, 1));
        assert_eq!(pts[1].tags.get("host").map(String::as_str), Some("b"));
    }

    #[test]
    fn csv_errors_name_the_line() {
        let no_ts = b"a,b\n1,2\n";
        assert_eq!(
            parse_metrics_csv(Ulid::new(), no_ts, &BTreeMap::new())
                .unwrap_err()
                .row,
            1
        );
        let bad = b"time,temp\n2026-12-01T08:00:00Z,1\n2026-12-01T08:01:00Z,hot\n";
        let e = parse_metrics_csv(Ulid::new(), bad, &BTreeMap::new()).unwrap_err();
        assert_eq!(e.row, 3);
        assert!(e.message.contains("not a number"));
        let bad_name = b"time,temp c\n2026-12-01T08:00:00Z,1\n";
        assert!(parse_metrics_csv(Ulid::new(), bad_name, &BTreeMap::new()).is_err());
    }

    #[test]
    fn ndjson_metrics_and_events() {
        let now = t(9, 0);
        let data = b"{\"name\":\"cpu\",\"value\":1,\"timestamp\":\"2026-12-01T08:00:00Z\"}\r\n\n{\"name\":\"cpu\",\"value\":2}\n";
        let pts = parse_metrics_ndjson(Ulid::new(), data, &BTreeMap::new(), now).unwrap();
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].timestamp, t(8, 0));
        assert_eq!(pts[1].timestamp, now);

        let bad = b"{\"name\":\"cpu\",\"value\":1}\nnot json\n";
        assert_eq!(
            parse_metrics_ndjson(Ulid::new(), bad, &BTreeMap::new(), now)
                .unwrap_err()
                .row,
            2
        );

        let events =
            b"{\"name\":\"signup\",\"properties\":{\"plan\":\"pro\"}}\n{\"name\":\"login\"}\n";
        let evs = parse_events_ndjson(events).unwrap();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].name, "signup");
    }

    #[test]
    fn tag_pairs() {
        let tags = parse_tag_pairs(&["device:pump-7".into(), "site=lab".into()]).unwrap();
        assert_eq!(tags.len(), 2);
        assert!(parse_tag_pairs(&["nope".into()]).is_err());
    }
}
