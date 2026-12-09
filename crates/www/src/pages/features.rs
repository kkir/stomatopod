use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, class, component, view},
};

use crate::{
    components::{
        BENCHMARKS_URL, CTA_PRIMARY, CTA_SECONDARY, EYEBROW, TEXT_LINK,
        benchmarks::benchmark_strip,
        card::title_mark,
        feature_previews::{FeaturePreview, feature_preview_pane},
    },
    seo,
};

struct Feature {
    title: &'static str,
    body: &'static str,
    /// `None` for text-only cards (no mock UI).
    preview: Option<FeaturePreview>,
}

/// Left column of the masonry stack (taller mocks + one short card).
const LEFT: &[Feature] = &[
    Feature {
        title: "Ingest from anything",
        body: "POST JSON events and metric points with a source ingest key, send OpenTelemetry metrics over OTLP/HTTP or gRPC, or import CSV and NDJSON files with the stoma CLI.",
        preview: Some(FeaturePreview::Ingest),
    },
    Feature {
        title: "SQL over your data",
        body: "Read-only SQL (DataFusion dialect) over each source's events and metrics, plus 1-minute and 1-hour rollup tables. Save a query once and run it from the console, API, or CLI.",
        preview: Some(FeaturePreview::Sql),
    },
    Feature {
        title: "REST API + OpenAPI",
        body: "JSON at /api/v1 with OpenAPI at /openapi.json. Script workflows or wire agents against a stable contract.",
        preview: Some(FeaturePreview::Api),
    },
    Feature {
        title: "Embedded storage",
        body: "SQLite metadata, WAL, and Parquet partitions on a local volume, with separate retention for raw points and rollups. No Postgres or managed DB required.",
        preview: None,
    },
    Feature {
        title: "Lightweight footprint",
        body: "Sample ~40 MiB RSS idle and ~80-100 MiB under moderate load, with headroom around ~1000 tracker events per second in the same process. Co-host with your app or run on a small VPS.",
        preview: None,
    },
];

/// Right column (remaining mocks + short card so columns balance).
const RIGHT: &[Feature] = &[
    Feature {
        title: "Console",
        body: "A server-rendered console for sources, metric charts, SQL, events, funnels, campaigns, and alerts - same design system as this site.",
        preview: Some(FeaturePreview::Dashboard),
    },
    Feature {
        title: "Alerts & digests",
        body: "Checked every minute: a metric over a window, an event count, or the value of any SQL query. Notify Slack, Telegram, or a signed webhook, and get scheduled digests.",
        preview: Some(FeaturePreview::Alerts),
    },
    Feature {
        title: "Web analytics included",
        body: "When a source is a website, drop in the cookieless /tracker.js for pageviews and custom events, then read traffic, funnels, and campaigns.",
        preview: Some(FeaturePreview::Tracker),
    },
    Feature {
        title: "stoma CLI",
        body: "Import files, read metric series, run SQL and saved queries, and manage alerts from the terminal. Built for humans and automation alike.",
        preview: Some(FeaturePreview::Cli),
    },
    Feature {
        title: "AGPL-3.0 license",
        body: "Open source. Fork it, self-host it, or embed the library crates in a larger product.",
        preview: None,
    },
];

#[page("/features/", with(seo::FEATURES))]
pub async fn features_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        // Intro
        <div class="mx-auto max-w-6xl px-3 sm:px-5 py-10 sm:py-14 pb-8 sm:pb-10">
            <p class=(class!(EYEBROW, "mb-3"))>"Product"</p>
            <h1 class="font-display font-bold text-3xl sm:text-4xl tracking-tight text-text-1">
                "Collect, query, and alert on your own data"
            </h1>
            <p class="mt-3 text-text-2 text-[15px] leading-relaxed max-w-2xl">
                "Stomatopod is a self-hosted event and metrics platform: ingest from any source, embedded storage, SQL, charts, and alerts in one small process, with tools for both people and agents."
            </p>
        </div>

        // Resource benchmarks: full-bleed strip
        benchmark_strip()

        <div class="mx-auto max-w-6xl px-3 sm:px-5 py-10 sm:py-14">
            // Two independent stacks side by side give a reliable
            // masonry-style packing.
            <div class="grid grid-cols-1 md:grid-cols-2 gap-5 items-start">
                feature_column(items: LEFT)
                feature_column(items: RIGHT)
            </div>

            // Methodology callout
            <aside class="mt-8 rounded-xl border border-border-1 bg-surface-1 px-4 py-4 sm:px-5 sm:py-5 shadow-sm shadow-inner-hi">
                <h2 class="text-text-1 text-[15px] font-semibold tracking-tight">
                    "Resource numbers are measured, not guessed"
                </h2>
                <p class="mt-2 text-muted-1 text-[13.5px] leading-relaxed max-w-3xl">
                    "We run a release binary through an idle / warm / ~10 / ~100 / ~1000 events-per-second ladder (tracker traffic) and sample process RSS. Reproduce with "
                    <code class="text-text-2 text-[12px] font-mono">"mise run bench:memory"</code>
                    " or read "
                    <a class=(TEXT_LINK) href=(BENCHMARKS_URL) target="_blank" rel="noopener noreferrer">
                        "BENCHMARKS.md"
                    </a>
                    " for the sample table and methodology."
                </p>
            </aside>

            <div class="mt-10 flex flex-wrap gap-3">
                <a class=(CTA_PRIMARY) href="/get-started/">"Get started"</a>
                <a class=(CTA_SECONDARY) href="/">"Back home"</a>
            </div>
        </div>
    })
}

#[component]
async fn feature_column(cx: &Cx, items: &'static [Feature]) -> Result<impl View> {
    Ok(view! {
        <div class="flex flex-col gap-5 min-w-0">
            #[key(feature.title)]
            for feature in items {
                feature_card(feature: feature)
            }
        </div>
    })
}

#[component]
async fn feature_card(cx: &Cx, feature: &'static Feature) -> Result<impl View> {
    Ok(view! {
        <article class="rounded-xl border border-border-1 bg-surface-1 shadow-sm shadow-inner-hi overflow-hidden">
            if let Some(kind) = feature.preview {
                feature_preview_pane(kind: kind)
                <div class="px-4 py-3 sm:px-5 sm:py-3.5 border-t border-border-1">
                    <h2 class="text-text-1 text-[16px] font-semibold tracking-tight">(feature.title)</h2>
                    <p class="mt-1 text-muted-1 text-[13.5px] leading-relaxed">(feature.body)</p>
                </div>
            } else {
                <div class="px-4 py-4 sm:px-5 sm:py-5">
                    <h2 class="inline-flex items-center gap-2.5 text-text-1 text-[16px] font-semibold tracking-tight">
                        title_mark()
                        (feature.title)
                    </h2>
                    <p class="mt-2 text-muted-1 text-[13.5px] leading-relaxed">(feature.body)</p>
                </div>
            }
        </article>
    })
}
