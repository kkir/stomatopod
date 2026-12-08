//! JSON metric ingest: payload types, timestamp parsing and validation.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::Deserialize;
use ulid::Ulid;

use stomatopod_core::domain::metric::MetricPoint;

/// Maximum points accepted in one `POST /api/v1/metrics` request.
pub const MAX_POINTS_PER_REQUEST: usize = 10_000;

/// A timestamp as clients send it: a number (seconds, milliseconds,
/// microseconds or nanoseconds since the epoch, told apart by magnitude) or a
/// string (RFC 3339, `YYYY-MM-DD HH:MM:SS[.f]` or `YYYY-MM-DD` in UTC, or a
/// numeric string).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum TimestampInput {
    Int(i64),
    Float(f64),
    Text(String),
}

impl TimestampInput {
    pub fn parse(&self) -> Option<DateTime<Utc>> {
        match self {
            TimestampInput::Int(n) => from_epoch_int(*n),
            TimestampInput::Float(f) => from_epoch(*f),
            TimestampInput::Text(s) => parse_timestamp_str(s),
        }
    }
}

/// Epoch number → time. Below 1e11 is seconds (until year 5138), below 1e14
/// milliseconds, below 1e17 microseconds, otherwise nanoseconds (what OTLP,
/// InfluxDB line protocol and many loggers write).
pub fn from_epoch(n: f64) -> Option<DateTime<Utc>> {
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let micros = if n < 1e11 {
        n * 1e6
    } else if n < 1e14 {
        n * 1e3
    } else if n < 1e17 {
        n
    } else {
        n / 1e3
    };
    DateTime::from_timestamp_micros(micros.round() as i64)
}

/// [`from_epoch`] for integers, without going through `f64` (which cannot
/// hold a nanosecond timestamp exactly).
pub fn from_epoch_int(n: i64) -> Option<DateTime<Utc>> {
    if n < 0 {
        return None;
    }
    if n < 100_000_000_000 {
        DateTime::from_timestamp(n, 0)
    } else if n < 100_000_000_000_000 {
        DateTime::from_timestamp_millis(n)
    } else if n < 100_000_000_000_000_000 {
        DateTime::from_timestamp_micros(n)
    } else {
        Some(DateTime::from_timestamp_nanos(n))
    }
}

pub fn parse_timestamp_str(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return from_epoch_int(n);
    }
    if let Ok(n) = s.parse::<f64>() {
        return from_epoch(n);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(naive.and_utc());
        }
    }
    // A bare day (CSV imports accept a `date` column): midnight UTC.
    if let Ok(day) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return day.and_hms_opt(0, 0, 0).map(|t| t.and_utc());
    }
    None
}

/// One metric sample in a JSON request.
#[derive(Debug, Clone, Deserialize)]
pub struct MetricPayload {
    pub name: String,
    pub value: f64,
    /// Defaults to the time the server received the request.
    pub timestamp: Option<TimestampInput>,
    /// Tag values may be strings, numbers or booleans; they are stored as
    /// strings.
    #[serde(default)]
    pub tags: BTreeMap<String, serde_json::Value>,
}

/// `POST /api/v1/metrics` body: `{"points": [...]}` or a bare array.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum MetricsBody {
    Wrapped { points: Vec<MetricPayload> },
    Bare(Vec<MetricPayload>),
}

impl MetricsBody {
    pub fn into_points(self) -> Vec<MetricPayload> {
        match self {
            MetricsBody::Wrapped { points } | MetricsBody::Bare(points) => points,
        }
    }
}

/// A rejected input row: its zero-based index (or line) and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowError {
    pub row: usize,
    pub message: String,
}

impl std::fmt::Display for RowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "row {}: {}", self.row, self.message)
    }
}

pub fn tag_value_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        serde_json::Value::Null => None,
        _ => None,
    }
}

/// Turn one payload into a validated point.
pub fn payload_to_point(
    source_id: Ulid,
    p: MetricPayload,
    now: DateTime<Utc>,
) -> Result<MetricPoint, String> {
    let timestamp = match &p.timestamp {
        None => now,
        Some(t) => t.parse().ok_or("unreadable timestamp")?,
    };
    let mut tags = BTreeMap::new();
    for (k, v) in p.tags {
        match v {
            serde_json::Value::Null => {}
            v => {
                let s = tag_value_string(&v)
                    .ok_or_else(|| format!("tag {k:?} must be a string, number or boolean"))?;
                tags.insert(k, s);
            }
        }
    }
    let point = MetricPoint {
        source_id,
        name: p.name,
        timestamp,
        value: p.value,
        tags,
    };
    point.validate().map_err(|e| e.to_string())?;
    Ok(point)
}

/// Validate a whole request. All-or-nothing: the first bad row rejects it.
pub fn build_points(
    source_id: Ulid,
    payloads: Vec<MetricPayload>,
    now: DateTime<Utc>,
) -> Result<Vec<MetricPoint>, RowError> {
    payloads
        .into_iter()
        .enumerate()
        .map(|(row, p)| {
            payload_to_point(source_id, p, now).map_err(|message| RowError { row, message })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn epoch_magnitudes() {
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let s = t.timestamp();
        assert_eq!(from_epoch(s as f64), Some(t));
        assert_eq!(from_epoch((s * 1_000) as f64), Some(t));
        assert_eq!(from_epoch((s * 1_000_000) as f64), Some(t));
        assert_eq!(from_epoch(-1.0), None);
        // Nanoseconds used to be read as microseconds (year ~55,000).
        let ns = t.timestamp_nanos_opt().unwrap();
        assert_eq!(from_epoch(ns as f64), Some(t));
        let precise = t + chrono::Duration::nanoseconds(123_456_789);
        let ns = precise.timestamp_nanos_opt().unwrap();
        assert_eq!(from_epoch_int(ns), Some(precise));
        assert_eq!(parse_timestamp_str(&ns.to_string()), Some(precise));
        assert_eq!(
            TimestampInput::Int(s * 1_000_000).parse(),
            Some(t),
            "microseconds"
        );
        assert_eq!(TimestampInput::Int(s * 1_000).parse(), Some(t));
        assert_eq!(TimestampInput::Int(s).parse(), Some(t));
        assert_eq!(TimestampInput::Int(-5).parse(), None);
    }

    #[test]
    fn timestamp_strings() {
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 8, 30, 0).unwrap();
        assert_eq!(parse_timestamp_str("2026-12-01T08:30:00Z"), Some(t));
        assert_eq!(parse_timestamp_str("2026-12-01T00:30:00-08:00"), Some(t));
        assert_eq!(parse_timestamp_str("2026-12-01 08:30:00"), Some(t));
        assert_eq!(parse_timestamp_str("2026-12-01 08:30"), Some(t));
        assert_eq!(parse_timestamp_str(&t.timestamp().to_string()), Some(t));
        assert_eq!(parse_timestamp_str("2026-12-01T08:30"), Some(t));
        assert_eq!(
            parse_timestamp_str("2026-12-01"),
            Some(Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap())
        );
        assert_eq!(parse_timestamp_str("yesterday"), None);
    }

    #[test]
    fn body_shapes_and_validation() {
        let now = Utc::now();
        let src = Ulid::new();
        let wrapped: MetricsBody = serde_json::from_str(
            r#"{"points":[{"name":"cpu","value":1.5,"tags":{"host":"a","core":3,"up":true,"gone":null}}]}"#,
        )
        .unwrap();
        let pts = build_points(src, wrapped.into_points(), now).unwrap();
        assert_eq!(pts[0].timestamp, now);
        assert_eq!(pts[0].tags.get("core").map(String::as_str), Some("3"));
        assert_eq!(pts[0].tags.get("up").map(String::as_str), Some("true"));
        assert!(!pts[0].tags.contains_key("gone"));

        let bare: MetricsBody =
            serde_json::from_str(r#"[{"name":"ok","value":1},{"name":"bad name","value":2}]"#)
                .unwrap();
        let err = build_points(src, bare.into_points(), now).unwrap_err();
        assert_eq!(err.row, 1);
        assert!(err.message.contains("invalid character"));
    }
}
