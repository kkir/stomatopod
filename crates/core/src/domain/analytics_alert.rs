use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::{
    domain::metric::validate_metric_name,
    query::metrics::{MetricAgg, TagFilter},
};

/// What kind of analytics condition an alert watches for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsAlertKind {
    /// Pageviews in the window exceed the baseline by `threshold` percent.
    TrafficSpike,
    /// Pageviews in the window fall below the baseline by `threshold` percent.
    TrafficDrop,
    /// A single referrer accounts for more than `threshold` percent of
    /// traffic in the window (viral spike detection).
    NewReferrerSpike,
    /// An aggregate of one metric over the window is above or below
    /// `threshold` (for example avg `cpu.usage` above 90).
    MetricThreshold,
    /// The number of events (optionally of one name) in the window is above
    /// or below `threshold`.
    EventCount,
    /// The first value of a read-only SQL query is above or below
    /// `threshold`. The query sets its own time range (use `now()`).
    SqlValue,
}

impl AnalyticsAlertKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AnalyticsAlertKind::TrafficSpike => "traffic_spike",
            AnalyticsAlertKind::TrafficDrop => "traffic_drop",
            AnalyticsAlertKind::NewReferrerSpike => "new_referrer_spike",
            AnalyticsAlertKind::MetricThreshold => "metric_threshold",
            AnalyticsAlertKind::EventCount => "event_count",
            AnalyticsAlertKind::SqlValue => "sql_value",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        Some(match s {
            "traffic_spike" => AnalyticsAlertKind::TrafficSpike,
            "traffic_drop" => AnalyticsAlertKind::TrafficDrop,
            "new_referrer_spike" => AnalyticsAlertKind::NewReferrerSpike,
            "metric_threshold" => AnalyticsAlertKind::MetricThreshold,
            "event_count" => AnalyticsAlertKind::EventCount,
            "sql_value" => AnalyticsAlertKind::SqlValue,
            _ => return None,
        })
    }

    /// True for the web-traffic kinds that compare against a baseline or a
    /// share; false for the absolute-threshold kinds.
    pub fn is_traffic(&self) -> bool {
        matches!(
            self,
            AnalyticsAlertKind::TrafficSpike
                | AnalyticsAlertKind::TrafficDrop
                | AnalyticsAlertKind::NewReferrerSpike
        )
    }
}

/// Which side of the threshold fires an absolute-threshold alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    #[default]
    Above,
    Below,
}

impl Comparison {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "above" | ">" | "gt" => Some(Self::Above),
            "below" | "<" | "lt" => Some(Self::Below),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Above => "above",
            Self::Below => "below",
        }
    }

    /// Does `value` cross `threshold` on this side? Equal does not fire.
    pub fn fires(&self, value: f64, threshold: f64) -> bool {
        match self {
            Self::Above => value > threshold,
            Self::Below => value < threshold,
        }
    }
}

/// Longest SQL accepted for a `sql_value` alert.
pub const MAX_ALERT_SQL_LEN: usize = 10_000;

/// Type-specific tuning. Stored as a JSON blob (`config` column) so the
/// schema needn't change as alert kinds gain parameters.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AnalyticsAlertConfig {
    /// Percent change (spike/drop/referrer).
    pub threshold: f64,
    /// Evaluation window in minutes.
    #[serde(default)]
    pub window_minutes: u32,
    /// `metric_threshold`, `event_count`, `sql_value`: fire above or below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<Comparison>,
    /// `metric_threshold`: the metric name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    /// `metric_threshold`: how points in the window are combined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agg: Option<MetricAgg>,
    /// `metric_threshold`: only points with these tags (ANDed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<TagFilter>,
    /// `event_count`: count only events with this name (all when unset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// `sql_value`: the query whose first value is compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
}

impl AnalyticsAlertConfig {
    /// Check that the fields `kind` needs are present and sane.
    pub fn validate(&self, kind: AnalyticsAlertKind) -> Result<(), String> {
        if !self.threshold.is_finite() {
            return Err("threshold must be a number".into());
        }
        if self.window_minutes > 7 * 24 * 60 {
            return Err("window must be at most 7 days".into());
        }
        match kind {
            AnalyticsAlertKind::MetricThreshold => {
                let name = self.metric.as_deref().unwrap_or("");
                validate_metric_name(name).map_err(|e| format!("metric: {e}"))?;
                if self.tags.iter().any(|t| t.key.is_empty()) {
                    return Err("tag filters need a key".into());
                }
            }
            AnalyticsAlertKind::EventCount => {
                if let Some(e) = &self.event {
                    if e.is_empty() || e.len() > 200 {
                        return Err("event name must be 1 to 200 characters".into());
                    }
                }
            }
            AnalyticsAlertKind::SqlValue => {
                let sql = self.sql.as_deref().unwrap_or("").trim();
                if sql.is_empty() {
                    return Err("sql is required".into());
                }
                if sql.len() > MAX_ALERT_SQL_LEN {
                    return Err(format!("sql longer than {MAX_ALERT_SQL_LEN} characters"));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// One line describing the condition, for lists and notifications, e.g.
    /// `avg of cpu.usage {host=a} over 5 min above 90`.
    pub fn describe(&self, kind: AnalyticsAlertKind) -> String {
        let op = self.op.unwrap_or_default().as_str();
        let t = self.threshold;
        let w = self.window_minutes.max(1);
        match kind {
            AnalyticsAlertKind::TrafficSpike => {
                format!("pageviews up {t}% on the previous {w} min")
            }
            AnalyticsAlertKind::TrafficDrop => {
                format!("pageviews down {t}% on the previous {w} min")
            }
            AnalyticsAlertKind::NewReferrerSpike => {
                format!("one referrer over {t}% of traffic in {w} min")
            }
            AnalyticsAlertKind::MetricThreshold => {
                let tags = if self.tags.is_empty() {
                    String::new()
                } else {
                    let inner: Vec<String> = self
                        .tags
                        .iter()
                        .map(|f| format!("{}={}", f.key, f.value))
                        .collect();
                    format!(" {{{}}}", inner.join(", "))
                };
                format!(
                    "{} of {}{tags} over {w} min {op} {t}",
                    self.agg.unwrap_or_default().as_str(),
                    self.metric.as_deref().unwrap_or("?"),
                )
            }
            AnalyticsAlertKind::EventCount => match &self.event {
                Some(e) => format!("\"{e}\" events in {w} min {op} {t}"),
                None => format!("events in {w} min {op} {t}"),
            },
            AnalyticsAlertKind::SqlValue => format!("SQL value {op} {t}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsAlert {
    pub id: Ulid,
    pub site_id: Ulid,
    pub kind: AnalyticsAlertKind,
    pub config: AnalyticsAlertConfig,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
}

/// A recorded firing of an alert. Powers the 1-hour cooldown and the
/// "last fired" UI column.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsAlertFire {
    pub id: Ulid,
    pub alert_id: Ulid,
    pub fired_at: DateTime<Utc>,
    pub payload: serde_json::Value,
}

/// Tasteful starter rules for a new site. Enabled so they start working as
/// soon as a notification destination is configured.
///
/// Thresholds are percent points as used by the evaluator:
/// - spike/drop: percent change vs the previous window baseline
/// - referrer spike: share of traffic from a single referrer
pub fn default_analytics_alerts(site_id: Ulid) -> Vec<AnalyticsAlert> {
    let now = Utc::now();
    // Stagger created_at so list order (DESC) is stable and readable.
    let mk = |kind: AnalyticsAlertKind, threshold: f64, window_minutes: u32, secs_ago: i64| {
        AnalyticsAlert {
            id: Ulid::new(),
            site_id,
            kind,
            config: AnalyticsAlertConfig {
                threshold,
                window_minutes,
                ..Default::default()
            },
            enabled: true,
            created_at: now - chrono::Duration::seconds(secs_ago),
        }
    };
    vec![
        // 2x traffic vs the prior window over an hour - catches launches,
        // outages recovering, and sudden campaign traffic.
        mk(AnalyticsAlertKind::TrafficSpike, 100.0, 60, 0),
        // ~half the usual volume - outages, broken deploy, tracking loss.
        mk(AnalyticsAlertKind::TrafficDrop, 50.0, 60, 1),
        // One referrer driving over a third of hour-window traffic - viral
        // posts, bot scrapes, or a broken inbound campaign.
        mk(AnalyticsAlertKind::NewReferrerSpike, 35.0, 60, 2),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_alerts_cover_common_anomalies() {
        let site = Ulid::new();
        let alerts = default_analytics_alerts(site);
        assert_eq!(alerts.len(), 3);
        assert!(alerts.iter().all(|a| a.site_id == site && a.enabled));
        let kinds: Vec<_> = alerts.iter().map(|a| a.kind).collect();
        assert!(kinds.contains(&AnalyticsAlertKind::TrafficSpike));
        assert!(kinds.contains(&AnalyticsAlertKind::TrafficDrop));
        assert!(kinds.contains(&AnalyticsAlertKind::NewReferrerSpike));
    }

    #[test]
    fn kinds_round_trip() {
        for k in [
            AnalyticsAlertKind::TrafficSpike,
            AnalyticsAlertKind::MetricThreshold,
            AnalyticsAlertKind::EventCount,
            AnalyticsAlertKind::SqlValue,
        ] {
            assert_eq!(AnalyticsAlertKind::from_str(k.as_str()), Some(k));
        }
    }

    #[test]
    fn validates_and_describes() {
        let mut c = AnalyticsAlertConfig {
            threshold: 90.0,
            window_minutes: 5,
            ..Default::default()
        };
        assert!(c.validate(AnalyticsAlertKind::MetricThreshold).is_err());
        c.metric = Some("cpu.usage".into());
        c.tags = vec![TagFilter {
            key: "host".into(),
            value: "a".into(),
        }];
        assert!(c.validate(AnalyticsAlertKind::MetricThreshold).is_ok());
        assert_eq!(
            c.describe(AnalyticsAlertKind::MetricThreshold),
            "avg of cpu.usage {host=a} over 5 min above 90"
        );
        c.metric = Some("bad name".into());
        assert!(c.validate(AnalyticsAlertKind::MetricThreshold).is_err());

        let e = AnalyticsAlertConfig {
            threshold: 1.0,
            window_minutes: 60,
            op: Some(Comparison::Below),
            event: Some("signup".into()),
            ..Default::default()
        };
        assert_eq!(
            e.describe(AnalyticsAlertKind::EventCount),
            "\"signup\" events in 60 min below 1"
        );
        assert!(AnalyticsAlertConfig::default()
            .validate(AnalyticsAlertKind::SqlValue)
            .is_err());
    }

    #[test]
    fn old_configs_still_parse() {
        let c: AnalyticsAlertConfig =
            serde_json::from_str(r#"{"threshold":50.0,"window_minutes":60}"#).unwrap();
        assert_eq!(c.op, None);
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"threshold":50.0,"window_minutes":60}"#
        );
    }

    #[test]
    fn comparison_is_strict() {
        assert!(Comparison::Above.fires(2.0, 1.0));
        assert!(!Comparison::Above.fires(1.0, 1.0));
        assert!(Comparison::Below.fires(0.0, 1.0));
    }
}
