//! Metric (numeric time series) query DTOs.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use super::pageviews::TimeRange;

/// How samples inside one time bucket are combined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MetricAgg {
    #[default]
    Avg,
    Sum,
    Min,
    Max,
    Count,
}

impl MetricAgg {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "avg" | "mean" => Some(Self::Avg),
            "sum" => Some(Self::Sum),
            "min" => Some(Self::Min),
            "max" => Some(Self::Max),
            "count" => Some(Self::Count),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Avg => "avg",
            Self::Sum => "sum",
            Self::Min => "min",
            Self::Max => "max",
            Self::Count => "count",
        }
    }
}

/// Exact-match tag filter (`key = value`). Filters are ANDed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagFilter {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricSeriesQuery {
    pub source_id: Ulid,
    pub name: String,
    pub range: TimeRange,
    /// Bucket width in seconds. `0` puts the whole range in one bucket
    /// (stamped with `range.start`).
    pub bucket_secs: u32,
    pub agg: MetricAgg,
    /// Split into one series per distinct value of this tag key.
    pub group_by: Option<String>,
    pub tag_filters: Vec<TagFilter>,
}

impl MetricSeriesQuery {
    /// Pick a bucket width that yields roughly `target` points for the range,
    /// rounded up to a familiar step (1s, 10s, 1m, 5m, 1h, 1d, ...).
    pub fn auto_bucket_secs(range: &TimeRange, target: u32) -> u32 {
        const STEPS: [u32; 12] = [
            1,
            5,
            10,
            30,
            60,
            300,
            600,
            1800,
            3600,
            6 * 3600,
            12 * 3600,
            86_400,
        ];
        let span = (range.end - range.start).num_seconds().max(1) as u64;
        let want = (span / target.max(1) as u64).max(1);
        STEPS
            .iter()
            .copied()
            .find(|s| *s as u64 >= want)
            .unwrap_or(86_400)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetricPointValue {
    pub ts: DateTime<Utc>,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetricSeries {
    /// Value of the `group_by` tag for this series (`None` when ungrouped or
    /// the tag is absent on these samples).
    pub group: Option<String>,
    pub points: Vec<MetricPointValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct MetricSeriesResult {
    pub name: String,
    pub agg: MetricAgg,
    pub bucket_secs: u32,
    /// Resolution of the stored data that answered: `0` for raw points,
    /// `60` or `3600` when a rollup was read.
    #[serde(default)]
    pub resolution_secs: u32,
    pub series: Vec<MetricSeries>,
}

/// One row of the metric catalog for a source.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetricInfo {
    pub name: String,
    pub points: u64,
    pub first_seen: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    /// Distinct tag keys seen on this metric in the range.
    pub tag_keys: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_bucket_picks_familiar_steps() {
        let end = Utc::now();
        let day = TimeRange {
            start: end - chrono::Duration::days(1),
            end,
        };
        assert_eq!(MetricSeriesQuery::auto_bucket_secs(&day, 300), 300);
        let hour = TimeRange {
            start: end - chrono::Duration::hours(1),
            end,
        };
        assert_eq!(MetricSeriesQuery::auto_bucket_secs(&hour, 300), 30);
        let year = TimeRange {
            start: end - chrono::Duration::days(365),
            end,
        };
        assert_eq!(MetricSeriesQuery::auto_bucket_secs(&year, 300), 86_400);
    }
}
