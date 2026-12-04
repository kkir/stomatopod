//! Analytics alert evaluation.
//!
//! Reuses the AI-firewall alert sinks (webhook/Slack/Telegram): a triggered
//! analytics condition is turned into an [`Incident`] with an `AnalyticsAlert`
//! trigger and fanned out to every notification channel on the site. A
//! background loop polls enabled alerts on a fixed interval and enforces a
//! per-alert cooldown.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use stomatopod_core::{
    domain::{
        alert_channel::AlertChannelKind,
        analytics_alert::{AnalyticsAlert, AnalyticsAlertFire, AnalyticsAlertKind},
        incident::{Incident, IncidentTrigger},
    },
    query::{
        metrics::{MetricAgg, MetricSeriesQuery},
        pageviews::{Granularity, PageviewsQuery, TimeRange, TopListField},
    },
    traits::{MetaStore, StorageBackend},
};
use tracing::{info, warn};
use ulid::Ulid;

use super::sinks::{AlertSink, SlackSink, TelegramSink, WebhookSink};

/// Don't re-fire the same alert within this window.
const COOLDOWN: Duration = Duration::from_secs(3600);

/// The observed metric and the threshold it crossed, for the fire payload.
#[derive(Debug, Clone, Copy)]
pub struct AlertSignal {
    pub value: f64,
    pub threshold: f64,
}

/// Pure trigger decision: given the kind/threshold and the measured `current`
/// and `baseline` metrics, decide whether the alert fires and with what value.
/// Kept side-effect-free so it can be tested directly.
pub fn decide(
    kind: AnalyticsAlertKind,
    threshold: f64,
    current: f64,
    baseline: f64,
) -> Option<AlertSignal> {
    match kind {
        AnalyticsAlertKind::TrafficSpike => {
            // New sites with no baseline can't spike-compare.
            if baseline <= 0.0 {
                return None;
            }
            let change = (current - baseline) / baseline * 100.0;
            (change >= threshold).then_some(AlertSignal {
                value: change,
                threshold,
            })
        }
        AnalyticsAlertKind::TrafficDrop => {
            if baseline <= 0.0 {
                return None;
            }
            let drop = (baseline - current) / baseline * 100.0;
            (drop >= threshold).then_some(AlertSignal {
                value: drop,
                threshold,
            })
        }
        AnalyticsAlertKind::NewReferrerSpike => (current > threshold).then_some(AlertSignal {
            value: current,
            threshold,
        }),
        // Absolute-threshold kinds compare in `evaluate_alert` (they need
        // the alert's comparison); treat a bare call as "above".
        AnalyticsAlertKind::MetricThreshold
        | AnalyticsAlertKind::EventCount
        | AnalyticsAlertKind::SqlValue => (current > threshold).then_some(AlertSignal {
            value: current,
            threshold,
        }),
    }
}

/// Measure the value an absolute-threshold alert compares, or `None` when
/// there is nothing to compare (no points for the metric, a SQL query with
/// no numeric first value, or a failed query).
pub async fn measure(
    alert: &AnalyticsAlert,
    backend: &Arc<dyn StorageBackend>,
    now: DateTime<Utc>,
) -> Option<f64> {
    let c = &alert.config;
    let window = c.window_minutes.max(1) as i64;
    let range = TimeRange {
        start: now - chrono::Duration::minutes(window),
        end: now,
    };
    match alert.kind {
        AnalyticsAlertKind::MetricThreshold => {
            let agg = c.agg.unwrap_or_default();
            let q = MetricSeriesQuery {
                source_id: alert.site_id,
                name: c.metric.clone()?,
                range,
                // One bucket for the whole window, from raw points.
                bucket_secs: 0,
                agg,
                group_by: None,
                tag_filters: c.tags.clone(),
            };
            let r = match backend.query_metric_series(&q).await {
                Ok(r) => r,
                Err(e) => {
                    warn!(alert = %alert.id, "metric alert query failed: {e}");
                    return None;
                }
            };
            match r.series.first().and_then(|s| s.points.first()) {
                Some(p) => Some(p.value),
                // No points: a count is zero; other aggregates are unknown.
                None => (agg == MetricAgg::Count).then_some(0.0),
            }
        }
        AnalyticsAlertKind::EventCount => {
            let name = c
                .event
                .as_deref()
                .map(|n| format!(" AND name = '{}'", n.replace('\'', "''")))
                .unwrap_or_default();
            let sql = format!(
                "SELECT COUNT(*) AS n FROM events \
                 WHERE \"timestamp\" >= to_timestamp_micros({}) \
                 AND \"timestamp\" <= to_timestamp_micros({}){name}",
                range.start.timestamp_micros(),
                range.end.timestamp_micros(),
            );
            match backend.run_sql(alert.site_id, &sql, 1).await {
                Ok(r) => r.rows.first().and_then(|row| row.get("n")).and_then(number),
                Err(e) => {
                    warn!(alert = %alert.id, "event count alert query failed: {e}");
                    None
                }
            }
        }
        AnalyticsAlertKind::SqlValue => {
            let sql = c.sql.as_deref()?;
            match backend.run_sql(alert.site_id, sql, 1).await {
                Ok(r) => {
                    let first = r.columns.first()?;
                    r.rows
                        .first()
                        .and_then(|row| row.get(&first.name))
                        .and_then(number)
                }
                Err(e) => {
                    warn!(alert = %alert.id, "SQL alert query failed: {e}");
                    None
                }
            }
        }
        _ => None,
    }
}

/// A JSON number, or a string holding one (DataFusion renders decimals and
/// 64-bit integers either way).
fn number(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        serde_json::Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
    .filter(|f: &f64| f.is_finite())
}

/// Gather the metrics an alert needs and run [`decide`] against them.
pub async fn evaluate_alert(
    alert: &AnalyticsAlert,
    backend: &Arc<dyn StorageBackend>,
    now: DateTime<Utc>,
) -> Option<AlertSignal> {
    let threshold = alert.config.threshold;
    let window = alert.config.window_minutes.max(1) as i64;
    if !alert.kind.is_traffic() {
        let value = measure(alert, backend, now).await?;
        let op = alert.config.op.unwrap_or_default();
        return op
            .fires(value, threshold)
            .then_some(AlertSignal { value, threshold });
    }

    let (current, baseline) = match alert.kind {
        AnalyticsAlertKind::TrafficSpike | AnalyticsAlertKind::TrafficDrop => {
            let range = TimeRange {
                start: now - chrono::Duration::minutes(window),
                end: now,
            };
            let cur = backend
                .query_pageviews(&pv_query(alert.site_id, range.clone()))
                .await
                .ok()?
                .total_pageviews as f64;
            let base = backend
                .query_pageviews(&pv_query(alert.site_id, range.previous()))
                .await
                .ok()?
                .total_pageviews as f64;
            (cur, base)
        }
        AnalyticsAlertKind::NewReferrerSpike => {
            let range = TimeRange {
                start: now - chrono::Duration::minutes(window),
                end: now,
            };
            let top = backend
                .query_top_list(alert.site_id, TopListField::Referrer, &range, 1, &[])
                .await
                .ok()?;
            let share = top.rows.first().map(|r| r.pct).unwrap_or(0.0);
            (share, 0.0)
        }
        _ => return None,
    };

    decide(alert.kind, threshold, current, baseline)
}

fn pv_query(site_id: Ulid, range: TimeRange) -> PageviewsQuery {
    PageviewsQuery {
        site_id,
        range,
        granularity: Granularity::Hour,
        filters: vec![],
    }
}

/// Build the incident dispatched when an alert fires.
fn alert_incident(alert: &AnalyticsAlert, sig: AlertSignal, now: DateTime<Utc>) -> Incident {
    Incident {
        id: Ulid::new(),
        site_id: alert.site_id,
        source: "analytics".into(),
        trigger: IncidentTrigger::AnalyticsAlert {
            alert_type: alert.kind.as_str().into(),
            value: sig.value,
            threshold: sig.threshold,
            summary: Some(alert.config.describe(alert.kind)),
        },
        opened_at: now,
    }
}

/// Has the alert fired within the cooldown window?
async fn in_cooldown(meta: &Arc<dyn MetaStore>, alert_id: Ulid, now: DateTime<Utc>) -> bool {
    match meta.last_analytics_alert_fire(alert_id).await {
        Ok(Some(fire)) => (now - fire.fired_at)
            .to_std()
            .map(|d| d < COOLDOWN)
            .unwrap_or(false),
        _ => false,
    }
}

/// Evaluate one alert end-to-end: measure, cooldown-check, record the fire,
/// and dispatch to every notification channel on the site. Returns true if
/// it fired.
#[allow(clippy::too_many_arguments)]
pub async fn process_alert(
    alert: &AnalyticsAlert,
    backend: &Arc<dyn StorageBackend>,
    meta: &Arc<dyn MetaStore>,
    webhook: &WebhookSink,
    slack: &SlackSink,
    telegram: &TelegramSink,
    now: DateTime<Utc>,
) -> bool {
    let Some(sig) = evaluate_alert(alert, backend, now).await else {
        return false;
    };
    if in_cooldown(meta, alert.id, now).await {
        return false;
    }

    let incident = alert_incident(alert, sig, now);
    let fire = AnalyticsAlertFire {
        id: Ulid::new(),
        alert_id: alert.id,
        fired_at: now,
        payload: serde_json::json!({
            "type": alert.kind.as_str(),
            "value": sig.value,
            "threshold": sig.threshold,
            "summary": alert.config.describe(alert.kind),
        }),
    };
    if let Err(e) = meta.record_analytics_alert_fire(&fire).await {
        warn!("failed to record analytics alert fire: {e}");
    }

    // Fan out to every destination configured for the site (best effort).
    if let Ok(channels) = meta.list_alert_channels(alert.site_id).await {
        for ch in channels {
            let sink: &dyn AlertSink = match ch.kind {
                AlertChannelKind::Webhook => webhook,
                AlertChannelKind::Slack => slack,
                AlertChannelKind::Telegram => telegram,
            };
            if let Err(e) = sink.dispatch(&ch, &incident).await {
                warn!("analytics alert dispatch failed: {e}");
            }
        }
    }
    true
}

/// Background loop: every `period`, evaluate all enabled analytics alerts.
pub async fn run_analytics_alert_evaluator(
    meta: Arc<dyn MetaStore>,
    backend: Arc<dyn StorageBackend>,
    period: Duration,
) {
    let client = super::sinks::alert_http_client();
    let webhook = WebhookSink::new(client.clone());
    let slack = SlackSink::new(client.clone());
    let telegram = TelegramSink::new(client);
    let mut ticker = tokio::time::interval(period);

    loop {
        ticker.tick().await;
        let alerts = match meta.list_enabled_analytics_alerts().await {
            Ok(a) => a,
            Err(e) => {
                warn!("analytics alert evaluator: list failed: {e}");
                continue;
            }
        };
        let now = Utc::now();
        let mut fired = 0;
        for alert in &alerts {
            if process_alert(alert, &backend, &meta, &webhook, &slack, &telegram, now).await {
                fired += 1;
            }
        }
        if fired > 0 {
            info!("analytics alert evaluator: {fired} alert(s) fired");
        }
    }
}
