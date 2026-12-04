//! `stoma alerts` - manage alerts: a metric crossing a threshold, event
//! counts, a SQL value, or web traffic spikes and drops.

use clap::{Args, Subcommand};

use crate::client::ApiClient;
use crate::req::Req;

#[derive(Subcommand)]
pub enum AlertsCommand {
    /// List alerts for a site.
    List {
        #[arg(long)]
        site: String,
    },
    /// Create an alert. Fires go to every notification channel configured
    /// for the site.
    Create(AlertSpec),
    /// Evaluate an alert against current data without saving it.
    Preview(AlertSpec),
    /// Delete an alert by id.
    Delete {
        #[arg(long)]
        site: String,
        #[arg(long)]
        alert: String,
    },
    /// Enable or disable an alert.
    Toggle {
        #[arg(long)]
        site: String,
        #[arg(long)]
        alert: String,
        /// Whether the alert should be enabled.
        #[arg(long, action = clap::ArgAction::Set, required = true)]
        enabled: bool,
    },
}

/// The condition of an alert, shared by `create` and `preview`.
#[derive(Args)]
pub struct AlertSpec {
    #[arg(long)]
    site: String,
    /// `metric_threshold`, `event_count`, `sql_value`, `traffic_spike`,
    /// `traffic_drop` or `new_referrer_spike`.
    #[arg(long = "type")]
    alert_type: String,
    /// Threshold: a value for metric, event count and SQL alerts, a percent
    /// for traffic alerts.
    #[arg(long, allow_negative_numbers = true)]
    threshold: f64,
    /// Evaluation window in minutes (default 5, or 60 for traffic alerts).
    #[arg(long)]
    window: Option<u32>,
    /// Fire `above` (default) or `below` the threshold.
    #[arg(long)]
    op: Option<String>,
    /// Metric alerts: the metric name.
    #[arg(long)]
    metric: Option<String>,
    /// Metric alerts: avg (default), sum, min, max or count.
    #[arg(long)]
    agg: Option<String>,
    /// Metric alerts: only points with this tag, as key=value (repeatable).
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// Event count alerts: count only this event name.
    #[arg(long)]
    event: Option<String>,
    /// SQL alerts: the query whose first value is compared.
    #[arg(long)]
    sql: Option<String>,
}

impl AlertSpec {
    fn body(&self) -> anyhow::Result<serde_json::Value> {
        let mut body = serde_json::json!({
            "type": self.alert_type,
            "threshold": self.threshold,
        });
        if let Some(w) = self.window {
            body["window_minutes"] = w.into();
        }
        for (key, v) in [
            ("op", &self.op),
            ("metric", &self.metric),
            ("agg", &self.agg),
            ("event", &self.event),
            ("sql", &self.sql),
        ] {
            if let Some(v) = v {
                body[key] = v.as_str().into();
            }
        }
        if !self.tags.is_empty() {
            let tags = self
                .tags
                .iter()
                .map(|t| match t.split_once('=') {
                    Some((k, v)) => Ok(serde_json::json!({"key": k, "value": v})),
                    None => anyhow::bail!("--tag {t:?} should be key=value"),
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            body["tags"] = tags.into();
        }
        Ok(body)
    }
}

pub fn build(cmd: &AlertsCommand) -> anyhow::Result<Req> {
    let req = match cmd {
        AlertsCommand::List { site } => Req::Get(format!("/api/v1/sites/{site}/analytics-alerts")),
        AlertsCommand::Create(spec) => Req::Post(
            format!("/api/v1/sites/{}/analytics-alerts", spec.site),
            spec.body()?,
        ),
        AlertsCommand::Preview(spec) => Req::Post(
            format!("/api/v1/sites/{}/analytics-alerts/preview", spec.site),
            spec.body()?,
        ),
        AlertsCommand::Delete { site, alert } => {
            Req::Delete(format!("/api/v1/sites/{site}/analytics-alerts/{alert}"))
        }
        AlertsCommand::Toggle {
            site,
            alert,
            enabled,
        } => {
            let body = serde_json::json!({ "enabled": enabled });
            Req::Patch(
                format!("/api/v1/sites/{site}/analytics-alerts/{alert}"),
                body,
            )
        }
    };
    Ok(req)
}

pub async fn run(cmd: &AlertsCommand, client: &ApiClient) -> anyhow::Result<()> {
    match build(cmd)?.send(client).await? {
        Some(value) => println!("{}", serde_json::to_string_pretty(&value)?),
        None => match cmd {
            AlertsCommand::Delete { alert, .. } => println!("deleted {alert}"),
            AlertsCommand::Toggle { alert, enabled, .. } => {
                println!("alert {alert} enabled={enabled}")
            }
            _ => {}
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Harness {
        #[command(subcommand)]
        cmd: AlertsCommand,
    }

    fn build_args(args: &[&str]) -> Req {
        let mut full = vec!["stoma"];
        full.extend_from_slice(args);
        build(&Harness::try_parse_from(full).expect("parse").cmd).expect("build")
    }

    #[test]
    fn list_alerts() {
        assert_eq!(
            build_args(&["list", "--site", "s"]),
            Req::Get("/api/v1/sites/s/analytics-alerts".into())
        );
    }

    #[test]
    fn create_alert() {
        match build_args(&[
            "create",
            "--site",
            "s",
            "--type",
            "traffic_spike",
            "--threshold",
            "200",
            "--window",
            "60",
        ]) {
            Req::Post(path, body) => {
                assert_eq!(path, "/api/v1/sites/s/analytics-alerts");
                assert_eq!(body["type"], "traffic_spike");
                assert_eq!(body["threshold"], 200.0);
                assert_eq!(body["window_minutes"], 60);
                assert!(body.get("channel_id").is_none());
            }
            other => panic!("expected POST, got {other:?}"),
        }
    }

    #[test]
    fn create_metric_alert_with_tags() {
        match build_args(&[
            "create",
            "--site",
            "s",
            "--type",
            "metric_threshold",
            "--metric",
            "cpu.usage",
            "--agg",
            "max",
            "--tag",
            "host=a",
            "--op",
            "above",
            "--threshold",
            "90",
        ]) {
            Req::Post(_, body) => {
                assert_eq!(body["metric"], "cpu.usage");
                assert_eq!(body["agg"], "max");
                assert_eq!(body["tags"][0]["key"], "host");
                assert_eq!(body["tags"][0]["value"], "a");
                assert!(body.get("window_minutes").is_none());
            }
            other => panic!("expected POST, got {other:?}"),
        }
    }

    #[test]
    fn preview_posts_to_preview() {
        match build_args(&[
            "preview",
            "--site",
            "s",
            "--type",
            "sql_value",
            "--sql",
            "SELECT 1",
            "--threshold",
            "-1",
        ]) {
            Req::Post(path, body) => {
                assert_eq!(path, "/api/v1/sites/s/analytics-alerts/preview");
                assert_eq!(body["sql"], "SELECT 1");
                assert_eq!(body["threshold"], -1.0);
            }
            other => panic!("expected POST, got {other:?}"),
        }
    }

    #[test]
    fn toggle_alert_patches() {
        match build_args(&[
            "toggle",
            "--site",
            "s",
            "--alert",
            "a1",
            "--enabled",
            "false",
        ]) {
            Req::Patch(path, body) => {
                assert_eq!(path, "/api/v1/sites/s/analytics-alerts/a1");
                assert_eq!(body["enabled"], false);
            }
            other => panic!("expected PATCH, got {other:?}"),
        }
    }

    #[test]
    fn delete_alert() {
        assert_eq!(
            build_args(&["delete", "--site", "s", "--alert", "a1"]),
            Req::Delete("/api/v1/sites/s/analytics-alerts/a1".into())
        );
    }
}
