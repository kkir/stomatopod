//! `/sites/{source_id}`: the per-source layout and its overview page.
//!
//! Websites get the traffic overview and the web analytics tabs (funnels,
//! campaigns, alerts); every source gets metrics, SQL, events, keys and
//! settings.

use chrono::{Duration, Utc};
use stomatopod_core::domain::site::SourceKind;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{Slot, layout, module_param, page},
    view::{View, component, view},
};
use ulid::Ulid;

use crate::{
    chart::{Kind, Series, chart, compact},
    components::card::{card, card_content, card_description, card_header, card_title},
    data,
};

pub mod alerts;
pub mod campaigns;
pub mod events;
pub mod funnels;
pub mod keys;
pub mod metrics;
pub mod settings;
pub mod sql;

module_param!(pub source_id: Ulid else not_found);

/// Which tab a page belongs to, set with `#[page(with(...))]`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Overview,
    Metrics,
    Sql,
    Events,
    Funnels,
    Campaigns,
    Alerts,
    Keys,
    Settings,
}

/// `(tab, label, URL suffix, websites only)`.
const TABS: [(Tab, &str, &str, bool); 9] = [
    (Tab::Overview, "Overview", "", false),
    (Tab::Metrics, "Metrics", "/metrics", false),
    (Tab::Sql, "SQL", "/sql", false),
    (Tab::Events, "Events", "/events", false),
    (Tab::Funnels, "Funnels", "/funnels", true),
    (Tab::Campaigns, "Campaigns", "/campaigns", true),
    (Tab::Alerts, "Alerts", "/alerts", false),
    (Tab::Keys, "Keys", "/keys", false),
    (Tab::Settings, "Settings", "/settings", false),
];

/// URL of a page of this source, e.g. `url(id, "/sql")`.
pub fn url(id: Ulid, suffix: &str) -> String {
    format!("/sites/{id}{suffix}")
}

#[layout]
async fn source_layout(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let id = *source_id(cx)?;
    let source = data::source(cx, id).await?;
    let current = try_context::<Tab>(cx).copied();
    let web = source.kind == SourceKind::Web;
    let tabs: Vec<_> = TABS.iter().filter(|t| web || !t.3).collect();
    Ok(view! {
        <div class="mb-6">
            <a href="/" class="text-sm text-muted-foreground hover:text-foreground">
                "← Sources"
            </a>
            <div class="mt-2 flex flex-wrap items-baseline gap-x-3">
                <h1 class="text-2xl font-semibold tracking-tight">(&source.name)</h1>
                <span class="text-sm text-muted-foreground">
                    (source.kind.as_str())
                    if !source.domain.is_empty() {
                        " · "
                        (&source.domain)
                    }
                </span>
                // Client-side: hidden until the element runs, choice kept
                // in the browser.
                <stoma-refresh class="ml-auto hidden items-center gap-2 text-sm text-muted-foreground data-ready:inline-flex">
                    <label for="auto-refresh">"Auto-refresh"</label>
                    <select
                        id="auto-refresh"
                        class="h-8 rounded-md border border-input bg-transparent px-2 text-sm text-foreground"
                    >
                        <option value="0">"Off"</option>
                        <option value="30">"30 s"</option>
                        <option value="60">"1 min"</option>
                        <option value="300">"5 min"</option>
                    </select>
                </stoma-refresh>
            </div>
            <nav
                class="mt-4 flex gap-1 overflow-x-auto border-b border-border"
                aria-label="Source"
            >
                for (tab, label, suffix, _) in tabs.iter().copied() {
                    <a
                        href=(url(id, suffix))
                        class="-mb-px shrink-0 border-b-2 px-3 py-2 text-sm font-medium aria-[current=page]:border-foreground aria-[current=page]:text-foreground border-transparent text-muted-foreground hover:text-foreground"
                        if current == Some(*tab) {
                            aria-current="page"
                        }
                    >
                        (label)
                    </a>
                }
            </nav>
        </div>
        (slot)
    })
}

#[page(with(Tab::Overview))]
async fn overview(cx: &Cx) -> Result<impl View> {
    let source = data::source(cx, *source_id(cx)?).await?;
    Ok(view! {
        if source.kind == SourceKind::Web {
            crate::analytics::traffic::overview(site: source.clone())
        } else {
            data_overview()
        }
    })
}

/// The overview of a source that isn't a website: volume and freshness.
#[component]
async fn data_overview(cx: &Cx) -> Result<impl View> {
    let id = *source_id(cx)?;
    let week = (Utc::now() - Duration::days(7)).to_rfc3339();
    let stats = data::sql(
        cx,
        id,
        &format!(
            "SELECT \
               (SELECT count(*) FROM events WHERE timestamp >= '{week}') AS events_7d, \
               (SELECT max(timestamp) FROM events) AS last_event, \
               (SELECT count(*) FROM metrics WHERE timestamp >= '{week}') AS points_7d, \
               (SELECT count(DISTINCT name) FROM metrics WHERE timestamp >= '{week}') AS metric_names, \
               (SELECT max(timestamp) FROM metrics) AS last_point"
        ),
        1,
    )
    .await?;
    let row = stats.rows.first().cloned().unwrap_or_default();
    let num = |k: &str| row.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (events_7d, points_7d, metric_names) =
        (num("events_7d"), num("points_7d"), num("metric_names"));
    let last = [
        data::time_cell(row.get("last_event")),
        data::time_cell(row.get("last_point")),
    ]
    .into_iter()
    .flatten()
    .max();

    let month = (Utc::now() - Duration::days(30)).to_rfc3339();
    let daily = data::sql(
        cx,
        id,
        &format!(
            "SELECT date_trunc('day', timestamp) AS day, count(*) AS n FROM events \
             WHERE timestamp >= '{month}' GROUP BY 1 ORDER BY 1"
        ),
        100,
    )
    .await?;
    let series = vec![Series {
        label: "Events".into(),
        points: daily
            .rows
            .iter()
            .filter_map(|r| Some((data::time_cell(r.get("day"))?, r.get("n")?.as_f64()?)))
            .collect(),
    }];

    let stat_cards = [
        ("Events, 7 days", compact(events_7d)),
        ("Metric points, 7 days", compact(points_7d)),
        ("Metrics", compact(metric_names)),
        (
            "Last data",
            last.map(data::ago).unwrap_or_else(|| "never".into()),
        ),
    ];
    Ok(view! {
        <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            for (label, value) in stat_cards {
                card(
                    card_header(
                        card_description((label))
                        <p class="text-2xl font-semibold tabular-nums">(value)</p>
                    )
                )
            }
        </div>
        <div class="mt-6">
            card(
                card_header(card_title("Events per day, last 30 days"))
                card_content(
                    chart(
                        series: series,
                        kind: Kind::Bar,
                        label: "Events per day".to_string()
                    )
                )
            )
        </div>
        if events_7d == 0.0 && points_7d == 0.0 {
            <p class="mt-6 text-sm text-muted-foreground">
                "No data yet. Create an ingest key on the "
                <a class="underline" href=(url(id, "/keys"))>"Keys"</a>
                " tab, then send events or metrics to "
                <code class="font-mono">"/api/v1/events"</code>
                ", "
                <code class="font-mono">"/api/v1/metrics"</code>
                " or OpenTelemetry's "
                <code class="font-mono">"/v1/metrics"</code>
                "."
            </p>
        }
    })
}
