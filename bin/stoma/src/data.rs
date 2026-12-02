//! `stoma metrics …` (read metric series) and `stoma import …` (load files).

use std::path::PathBuf;

use clap::Subcommand;
use serde_json::Value;

use crate::client::ApiClient;

#[derive(Subcommand)]
pub enum MetricsCommand {
    /// List metric names seen for a source, with point counts and tag keys.
    List {
        /// Source ULID or domain.
        #[arg(long)]
        site: String,
        #[arg(long, default_value = "30d")]
        range: String,
    },
    /// Bucketed time series for one metric.
    Series {
        #[arg(long)]
        site: String,
        /// Metric name, e.g. cpu.usage.
        #[arg(long)]
        name: String,
        /// Preset window: 1h, 6h, 24h, 7d, 30d, ...
        #[arg(long, default_value = "24h")]
        range: String,
        /// RFC 3339, epoch, or YYYY-MM-DD (with --to overrides --range).
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        /// Bucket width: 60, 30s, 5m, 1h, 1d (default: auto).
        #[arg(long)]
        bucket: Option<String>,
        /// avg, sum, min, max or count.
        #[arg(long, default_value = "avg")]
        agg: String,
        /// Split into one series per value of this tag.
        #[arg(long)]
        group_by: Option<String>,
        /// Repeatable key:value tag filter.
        #[arg(long)]
        tag: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum ImportCommand {
    /// Load a CSV or NDJSON file of metric points into a source.
    Metrics {
        /// File to upload.
        file: PathBuf,
        /// csv or ndjson (default: from the file extension).
        #[arg(long)]
        format: Option<String>,
        /// Repeatable key:value tag added to every point.
        #[arg(long)]
        tag: Vec<String>,
        /// Source ingest key (sk_live_...).
        #[arg(long, env = "STOMATOPOD_INGEST_KEY", hide_env_values = true)]
        ingest_key: String,
    },
    /// Load an NDJSON file of events into a source.
    Events {
        file: PathBuf,
        #[arg(long, env = "STOMATOPOD_INGEST_KEY", hide_env_values = true)]
        ingest_key: String,
    },
}

fn format_for(file: &std::path::Path, explicit: Option<&str>) -> anyhow::Result<&'static str> {
    let f = explicit
        .map(str::to_ascii_lowercase)
        .or_else(|| {
            file.extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
        })
        .unwrap_or_default();
    match f.as_str() {
        "csv" => Ok("csv"),
        "ndjson" | "jsonl" | "json" => Ok("ndjson"),
        other => {
            anyhow::bail!("cannot tell the file format from {other:?}; pass --format csv|ndjson")
        }
    }
}

pub async fn run_metrics(cmd: &MetricsCommand, client: &ApiClient) -> anyhow::Result<()> {
    let result: Value = match cmd {
        MetricsCommand::List { site, range } => {
            client
                .get_query(
                    &format!("/api/v1/sources/{site}/metrics"),
                    &[("range", range.clone())],
                )
                .await?
        }
        MetricsCommand::Series {
            site,
            name,
            range,
            from,
            to,
            bucket,
            agg,
            group_by,
            tag,
        } => {
            let mut q: Vec<(&str, String)> = vec![("range", range.clone()), ("agg", agg.clone())];
            if let (Some(f), Some(t)) = (from, to) {
                q.push(("from", f.clone()));
                q.push(("to", t.clone()));
            }
            if let Some(b) = bucket {
                q.push(("bucket", b.clone()));
            }
            if let Some(g) = group_by {
                q.push(("group_by", g.clone()));
            }
            q.extend(tag.iter().map(|t| ("tag", t.clone())));
            client
                .get_query(&format!("/api/v1/sources/{site}/metrics/{name}"), &q)
                .await?
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

pub async fn run_import(cmd: &ImportCommand, client: &ApiClient) -> anyhow::Result<()> {
    let result = match cmd {
        ImportCommand::Metrics {
            file,
            format,
            tag,
            ingest_key,
        } => {
            let fmt = format_for(file, format.as_deref())?;
            let body = std::fs::read(file)?;
            let content_type = if fmt == "csv" {
                "text/csv"
            } else {
                "application/x-ndjson"
            };
            let mut q: Vec<(&str, String)> = vec![("format", fmt.to_string())];
            q.extend(tag.iter().map(|t| ("tag", t.clone())));
            client
                .post_raw("/api/v1/import/metrics", &q, ingest_key, content_type, body)
                .await?
        }
        ImportCommand::Events { file, ingest_key } => {
            let body = std::fs::read(file)?;
            client
                .post_raw(
                    "/api/v1/import/events",
                    &[],
                    ingest_key,
                    "application/x-ndjson",
                    body,
                )
                .await?
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_detection() {
        assert_eq!(format_for("a.csv".as_ref(), None).unwrap(), "csv");
        assert_eq!(format_for("a.jsonl".as_ref(), None).unwrap(), "ndjson");
        assert_eq!(format_for("a.txt".as_ref(), Some("CSV")).unwrap(), "csv");
        assert!(format_for("a.txt".as_ref(), None).is_err());
    }
}
