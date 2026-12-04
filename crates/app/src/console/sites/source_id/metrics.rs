//! `/sites/{source_id}/metrics`: chart one metric, optionally split by a tag.

use chrono::{Duration, Utc};
use stomatopod_core::query::{
    metrics::{MetricAgg, MetricSeriesQuery},
    pageviews::TimeRange,
};
use topcoat::{
    Result,
    context::Cx,
    router::{page, query_params},
    view::{View, attributes, view},
};

use super::{Tab, source_id, url};
use crate::{
    chart::{Kind, MAX_SERIES, Series, chart, compact},
    components::{
        button::button,
        card::{card, card_content, card_description, card_header, card_title},
        table::{table, table_body, table_cell, table_head, table_header, table_row},
    },
    data,
};

/// Time ranges offered on the page, as `(value, label, length)`.
const RANGES: [(&str, &str, i64); 4] = [
    ("1h", "Last hour", 3600),
    ("24h", "Last 24 hours", 86_400),
    ("7d", "Last 7 days", 7 * 86_400),
    ("30d", "Last 30 days", 30 * 86_400),
];

const AGGS: [MetricAgg; 5] = [
    MetricAgg::Avg,
    MetricAgg::Sum,
    MetricAgg::Min,
    MetricAgg::Max,
    MetricAgg::Count,
];

#[query_params(error = bad_request)]
struct MetricsQuery {
    name: Option<String>,
    range: Option<String>,
    agg: Option<String>,
    group_by: Option<String>,
}

#[page(with(Tab::Metrics))]
async fn metrics_page(cx: &Cx) -> Result<impl View> {
    let id = *source_id(cx)?;
    let q = query_params::<MetricsQuery>(cx)?;
    let (range_key, range_label, secs) = RANGES
        .into_iter()
        .find(|(k, ..)| Some(*k) == q.range.as_deref())
        .unwrap_or(RANGES[1]);
    let end = Utc::now();
    let range = TimeRange {
        start: end - Duration::seconds(secs),
        end,
    };
    let agg = q
        .agg
        .as_deref()
        .and_then(MetricAgg::parse)
        .unwrap_or_default();

    let st = data::state(cx);
    let catalog = st.backend.list_metrics(id, &range).await?;
    // Default to the first metric so the page shows a chart straight away.
    let selected = q
        .name
        .clone()
        .or_else(|| catalog.first().map(|m| m.name.clone()));
    let info = selected
        .as_deref()
        .and_then(|n| catalog.iter().find(|m| m.name == n));
    let group_by = q
        .group_by
        .clone()
        .filter(|g| info.is_some_and(|m| m.tag_keys.contains(g)));

    let mut series = Vec::new();
    let mut bucket_secs = 0;
    let mut resolution_secs = 0;
    if let Some(name) = &selected {
        let query = MetricSeriesQuery {
            source_id: id,
            name: name.clone(),
            bucket_secs: MetricSeriesQuery::auto_bucket_secs(&range, 120),
            range: range.clone(),
            agg,
            group_by: group_by.clone(),
            tag_filters: Vec::new(),
        };
        let result = st.backend.query_metric_series(&query).await?;
        bucket_secs = result.bucket_secs;
        resolution_secs = result.resolution_secs;
        series = result
            .series
            .into_iter()
            .map(|s| Series {
                label: match (&group_by, s.group) {
                    (Some(_), Some(g)) => g,
                    (Some(_), None) => "(none)".into(),
                    (None, _) => name.clone(),
                },
                points: s.points.into_iter().map(|p| (p.ts, p.value)).collect(),
            })
            .collect();
        // Keep the busiest series when a tag has more values than colors.
        series.sort_by_key(|s| std::cmp::Reverse(s.points.len()));
        series.truncate(MAX_SERIES);
        series.sort_by(|a, b| a.label.cmp(&b.label));
    }

    let title = match &selected {
        Some(name) => format!("{name}, {} per {}", agg.as_str(), bucket_label(bucket_secs)),
        None => "No metrics".into(),
    };
    let tag_keys = info.map(|m| m.tag_keys.clone()).unwrap_or_default();
    let chart_label = format!("{title}, {}", range_label.to_lowercase());
    Ok(view! {
        if catalog.is_empty() {
            <p class="text-sm text-muted-foreground">
                "No metric points in this range. Send some to "
                <code class="font-mono">"/api/v1/metrics"</code>
                " or OpenTelemetry's "
                <code class="font-mono">"/v1/metrics"</code>
                " with an ingest key from the "
                <a class="underline" href=(url(id, "/keys"))>"Keys"</a>
                " tab."
            </p>
        }
        <form
            method="get"
            class="mb-6 flex flex-wrap items-end gap-3"
            aria-label="Chart options"
        >
            <label class="grid gap-1 text-sm">
                <span class="text-muted-foreground">"Metric"</span>
                <select name="name" class=(SELECT)>
                    for m in &catalog {
                        <option
                            value=(&m.name)
                            selected=(Some(&m.name) == selected.as_ref())
                        >
                            (&m.name)
                        </option>
                    }
                </select>
            </label>
            <label class="grid gap-1 text-sm">
                <span class="text-muted-foreground">"Range"</span>
                <select name="range" class=(SELECT)>
                    for (key, label, _) in RANGES {
                        <option value=(key) selected=(key == range_key)>(label)</option>
                    }
                </select>
            </label>
            <label class="grid gap-1 text-sm">
                <span class="text-muted-foreground">"Aggregate"</span>
                <select name="agg" class=(SELECT)>
                    for a in AGGS {
                        <option value=(a.as_str()) selected=(a == agg)>
                            (a.as_str())
                        </option>
                    }
                </select>
            </label>
            <label class="grid gap-1 text-sm">
                <span class="text-muted-foreground">"Split by tag"</span>
                <select name="group_by" class=(SELECT)>
                    <option value="">"None"</option>
                    for key in &tag_keys {
                        <option value=(key) selected=(Some(key) == group_by.as_ref())>
                            (key)
                        </option>
                    }
                </select>
            </label>
            button(attrs: attributes! { type="submit" }, "Show")
        </form>
        card(
            card_header(
                card_title((&title))
                if resolution_secs > 0 {
                    card_description(
                        "Read from " (bucket_label(resolution_secs)) " rollups."
                    )
                }
            )
            card_content(chart(series: series, kind: Kind::Line, label: chart_label))
        )
        if !catalog.is_empty() {
            <h2 class="mt-8 mb-3 text-lg font-semibold">"Metrics in this range"</h2>
            table(
                table_header(
                    table_row(
                        table_head("Name")
                        table_head(attrs: attributes! { class="text-right" }, "Points")
                        table_head("Tags")
                        table_head("Last seen")
                    )
                )
                table_body(
                    for m in &catalog {
                        table_row(
                            table_cell(
                                <a
                                    class="font-mono underline-offset-4 hover:underline"
                                    href=(format!(
                                        "{}?name={}&range={range_key}",
                                        url(id, "/metrics"),
                                        urlencode(&m.name),
                                    ))
                                >
                                    (&m.name)
                                </a>
                            )
                            table_cell(
                                attrs: attributes! { class="text-right tabular-nums" },
                                (compact(m.points as f64))
                            )
                            table_cell(
                                attrs: attributes! { class="font-mono text-muted-foreground" },
                                (m.tag_keys.join(", "))
                            )
                            table_cell((data::ago(m.last_seen)))
                        )
                    }
                )
            )
        }
    })
}

const SELECT: &str = "h-9 rounded-md border border-input bg-transparent px-3 text-sm";

fn bucket_label(secs: u32) -> String {
    match secs {
        0 => "bucket".into(),
        s if s % 86_400 == 0 => plural(s / 86_400, "day"),
        s if s % 3600 == 0 => plural(s / 3600, "hour"),
        s if s % 60 == 0 => plural(s / 60, "minute"),
        s => plural(s, "second"),
    }
}

fn plural(n: u32, unit: &str) -> String {
    if n == 1 {
        unit.into()
    } else {
        format!("{n} {unit}s")
    }
}

/// Percent-encode a query value (metric names are mostly `[a-z0-9._]`).
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets() {
        assert_eq!(bucket_label(60), "minute");
        assert_eq!(bucket_label(300), "5 minutes");
        assert_eq!(bucket_label(86_400), "day");
        assert_eq!(bucket_label(10), "10 seconds");
    }

    #[test]
    fn encodes() {
        assert_eq!(urlencode("cpu.load_1m"), "cpu.load_1m");
        assert_eq!(urlencode("a b&c"), "a%20b%26c");
    }
}
