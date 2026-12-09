//! Scaled-down feature previews that mirror the console's UI patterns (stat
//! tiles, cards with section marks, SQL results, install snippet, range pills,
//! alert rows). Decorative: the surrounding feature title is the accessible
//! name, so each preview is hidden from assistive technology.

use topcoat::{
    Result,
    context::Cx,
    view::{View, component, view},
};

use super::{
    card::card,
    stat::{Delta, stat_tile},
};

// Console control classes, with cursor-default so mocks never look live.
const BTN_PRIMARY: &str = "inline-flex items-center gap-1.5 px-[15px] py-2 rounded-[10px] text-[13px] font-semibold tracking-tight cursor-default bg-grad-btn text-[#032621] shadow-glow";
const BTN_GHOST: &str = "inline-flex items-center gap-1.5 px-[13px] py-1.5 rounded-[10px] text-[12px] font-semibold tracking-tight cursor-default bg-text-1/3 text-text-2 border border-border-2 shadow-inner-hi";
const PRE: &str = "bg-black/40 border border-border-1 rounded-lg p-3 overflow-hidden m-0";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FeaturePreview {
    Ingest,
    Sql,
    Tracker,
    Dashboard,
    Alerts,
    Api,
    Cli,
}

/// A preview in a simple window frame, scaled to ~0.62 of console size.
#[component]
pub async fn feature_preview_pane(cx: &Cx, kind: FeaturePreview) -> Result<impl View> {
    Ok(view! {
        <div
            class="border-b border-border-1 bg-bg overflow-hidden select-none pointer-events-none cursor-default"
            aria-hidden="true"
        >
            <div class="relative h-[16rem] sm:h-[18rem] overflow-hidden">
                <div class="origin-top-left scale-[0.62] w-[161%] h-[161%] min-w-[42rem] pointer-events-none cursor-default">
                    match kind {
                        FeaturePreview::Ingest => ingest_preview(),
                        FeaturePreview::Sql => sql_preview(),
                        FeaturePreview::Tracker => tracker_preview(),
                        FeaturePreview::Dashboard => dashboard_preview(),
                        FeaturePreview::Alerts => alerts_preview(),
                        FeaturePreview::Api => api_preview(),
                        FeaturePreview::Cli => cli_preview(),
                    }
                </div>
            </div>
        </div>
    })
}

/// The install-tracker card from a web source's page.
#[component]
async fn tracker_preview(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="p-3 bg-bg h-full">
            card(
                title: Some("Install the tracker"),
                <p class="text-muted-1 text-[12.5px] leading-relaxed mb-3">
                    "Paste this snippet into the "
                    <code class="bg-black/40 rounded px-1 py-0.5 text-[12px] font-mono text-text-2">"<head>"</code>
                    " of every page on "
                    <span class="text-text-2 font-medium">"example.com"</span>
                    "."
                </p>
                <pre class="bg-black/40 border border-border-1 rounded-lg p-3 overflow-hidden mb-3"><code class="text-[12px] font-mono text-teal-hi break-all whitespace-pre-wrap">"<script defer src=\"https://app.local/tracker.js\" data-site=\"pk_demo…\"></script>"</code></pre>
                <div class="flex flex-wrap items-center gap-2">
                    <span class=(BTN_GHOST)>"Copy"</span>
                    <span class="text-muted-1 text-[12px]">"Docs →"</span>
                </div>
            )
        </div>
    })
}

/// A source overview: console navigation, stats and a chart.
#[component]
async fn dashboard_preview(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="h-full grid grid-cols-[132px_minmax(0,1fr)] bg-bg font-ui text-text-1">
            <aside class="flex flex-col gap-0 pt-3 pb-2 px-2.5 bg-bg-2/65 border-r border-border-1">
                <div class="inline-flex items-center gap-2 px-1.5 font-display font-bold text-[14px] tracking-tight">
                    <span class="bg-iri inline-block h-3 w-3 rounded-sm"></span>
                    <span>"Stomatopod"</span>
                </div>
                <span class="text-[10.5px] font-semibold uppercase tracking-wider text-muted-2 mx-1.5 mt-4 mb-1">
                    "Console"
                </span>
                <div class="flex flex-col gap-0.5">
                    <span class="relative px-2.5 py-1.5 rounded-[10px] text-[13px] font-medium text-text-1 bg-teal-soft before:content-[''] before:absolute before:left-0 before:top-1.5 before:bottom-1.5 before:w-[3px] before:rounded-full before:bg-iri">
                        "Sources"
                    </span>
                    <span class="px-2.5 py-1.5 rounded-[10px] text-[13px] font-medium text-muted-1">"API Keys"</span>
                    <span class="px-2.5 py-1.5 rounded-[10px] text-[13px] font-medium text-muted-1">"Docs"</span>
                </div>
            </aside>
            <div class="min-w-0 p-3 overflow-hidden">
                <div class="flex justify-between items-center gap-3 mb-3">
                    <p class="text-[18px] font-bold tracking-tight text-text-1 leading-tight">"pump-fleet"</p>
                    <div class="inline-flex items-center h-8 gap-0.5 p-[3px] rounded-[11px] bg-surface-2/80 border border-border-1 shadow-inner-hi">
                        <span class="inline-flex items-center justify-center h-full px-2.5 rounded-[8px] text-[11px] font-semibold text-muted-1">"1h"</span>
                        <span class="inline-flex items-center justify-center h-full px-2.5 rounded-[8px] text-[11px] font-semibold bg-grad-btn text-[#032621]">"24h"</span>
                        <span class="inline-flex items-center justify-center h-full px-2.5 rounded-[8px] text-[11px] font-semibold text-muted-1">"7d"</span>
                    </div>
                </div>
                <div class="grid grid-cols-3 gap-3 mb-3">
                    stat_tile(label: "Events", value: "184k", delta: Delta::Up(12.4))
                    stat_tile(label: "Metric points", value: "2.3M", delta: Delta::Up(4.2))
                    stat_tile(label: "Error events", value: "312", delta: Delta::Down(2.1))
                </div>
                card(
                    <svg class="w-full h-[96px] block" viewBox="0 0 400 96" preserveAspectRatio="none">
                        <polyline
                            fill="none"
                            stroke="#2dd4bf"
                            stroke-width="2"
                            points="0,70 40,64 80,52 120,58 160,36 200,42 240,24 280,30 320,18 360,26 400,14"
                        ></polyline>
                        <polyline
                            fill="none"
                            stroke="#22d3ee"
                            stroke-width="1.5"
                            stroke-dasharray="4 3"
                            opacity="0.7"
                            points="0,78 40,74 80,66 120,70 160,54 200,58 240,46 280,50 320,40 360,44 400,36"
                        ></polyline>
                    </svg>
                )
            </div>
        </div>
    })
}

/// Ingest: a metrics POST and an OTLP exporter setting.
#[component]
async fn ingest_preview(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="p-3 bg-bg h-full flex flex-col gap-3">
            card(
                title: Some("POST /api/v1/metrics"),
                <pre class=(PRE)><code class="text-[12px] font-mono text-text-2 whitespace-pre">"curl -X POST https://data.local/api/v1/metrics \\\n  -H \"Authorization: Bearer sk_live_…\" \\\n  -d '[{\"name\":\"pump.pressure\",\"value\":4.2,\n        \"tags\":{\"device\":\"pump-7\"}}]'"</code></pre>
            )
            card(
                title: Some("OpenTelemetry"),
                <pre class=(PRE)><code class="text-[12px] font-mono text-teal-hi whitespace-pre">"OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=https://data.local/v1/metrics"</code></pre>
            )
        </div>
    })
}

/// The SQL page: a query and its result table.
#[component]
async fn sql_preview(cx: &Cx) -> Result<impl View> {
    let rows: [(&str, &str, &str); 3] = [
        ("09:00", "web-1", "0.41"),
        ("09:00", "web-2", "0.37"),
        ("10:00", "web-1", "0.58"),
    ];
    Ok(view! {
        <div class="p-3 bg-bg h-full">
            card(
                title: Some("SQL"),
                <pre class="bg-black/40 border border-border-1 rounded-lg p-3 overflow-hidden m-0 mb-3"><code class="text-[12px] font-mono text-text-2 whitespace-pre">"SELECT date_trunc('hour', timestamp) AS hour,\n       tags->>'host' AS host, avg(value)\nFROM metrics WHERE name = 'cpu.usage'\nGROUP BY 1, 2 ORDER BY 1"</code></pre>
                <div class="flex items-center gap-2 mb-3">
                    <span class=(BTN_PRIMARY)>"Run"</span>
                    <span class=(BTN_GHOST)>"Save query"</span>
                </div>
                <table class="w-full text-left text-[12px] font-mono">
                    <thead>
                        <tr class="text-muted-1 border-b border-border-1">
                            <th class="py-1.5 font-semibold">"hour"</th>
                            <th class="py-1.5 font-semibold">"host"</th>
                            <th class="py-1.5 font-semibold text-right">"avg(value)"</th>
                        </tr>
                    </thead>
                    <tbody>
                        for (hour, host, value) in rows {
                            <tr class="text-text-2 border-b border-border-1 last:border-b-0">
                                <td class="py-1.5">(hour)</td>
                                <td class="py-1.5">(host)</td>
                                <td class="py-1.5 text-right tabular-nums">(value)</td>
                            </tr>
                        }
                    </tbody>
                </table>
            )
        </div>
    })
}

/// Alert rows: `(name, detail, state, state class)`.
const ALERTS: [(&str, &str, &str, &str); 3] = [
    (
        "Pump pressure high",
        "max pump.pressure > 6 · device:pump-7 · 5m",
        "Firing",
        "text-red",
    ),
    (
        "Error spike",
        "event error > 50 · 15m",
        "OK",
        "text-muted-1",
    ),
    ("No signups", "event signup < 1 · 60m", "OK", "text-muted-1"),
];

/// The alerts list.
#[component]
async fn alerts_preview(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="p-3 bg-bg h-full">
            <div class="flex justify-between items-center mb-3">
                <p class="text-[18px] font-bold tracking-tight text-text-1">"Alerts"</p>
                <span class=(BTN_PRIMARY)>"+ New alert"</span>
            </div>
            card(
                <div class="flex flex-col">
                    for (name, detail, badge, badge_class) in ALERTS {
                        <div class="flex items-center justify-between gap-3 py-2.5 border-t border-border-1 first:border-t-0">
                            <div class="min-w-0">
                                <div class="text-text-1 text-[13px] font-medium">
                                    (name)
                                    <span class=(format!("ml-2 text-[11px] font-semibold uppercase tracking-wide {badge_class}"))>
                                        (badge)
                                    </span>
                                </div>
                                <div class="text-muted-1 text-xs">(detail)</div>
                            </div>
                            <div class="flex items-center gap-2 shrink-0">
                                <span class=(BTN_GHOST)>"Edit"</span>
                                <span class=(BTN_GHOST)>"Delete"</span>
                            </div>
                        </div>
                    }
                </div>
            )
        </div>
    })
}

/// A JSON API response.
#[component]
async fn api_preview(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="p-3 bg-bg h-full">
            card(
                title: Some("POST /api/v1/sources/…/sql"),
                <pre class=(PRE)><code class="text-[12px] font-mono text-text-2 whitespace-pre">"{\n  \"columns\": [{\"name\": \"plan\", …}, {\"name\": \"signups\", …}],\n  \"rows\": [{\"plan\": \"pro\", \"signups\": 412}, …],\n  \"truncated\": false,\n  \"elapsed_ms\": 18\n}"</code></pre>
                <div class="mt-3 flex flex-wrap gap-2">
                    <span class=(BTN_GHOST)>"/openapi.json"</span>
                    <span class=(BTN_GHOST)>"Copy curl"</span>
                </div>
            )
        </div>
    })
}

/// `stoma` CLI output.
#[component]
async fn cli_preview(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="p-3 bg-bg h-full">
            card(
                title: Some("stoma CLI"),
                <pre class="bg-black/40 border border-border-1 rounded-lg p-3 overflow-hidden m-0 font-mono text-[12px] leading-relaxed text-text-2"><span class="text-teal-hi">"$ "</span>"stoma sql --site pumps --format table \\\n  \"SELECT tags->>'device' AS device, max(value)\n   FROM metrics WHERE name = 'pump.pressure' GROUP BY 1\"\n\ndevice  max(value)\n------  ----------\npump-3  4.66\npump-7  5.02\n(2 rows)"</pre>
            )
        </div>
    })
}
