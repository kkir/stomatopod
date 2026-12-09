use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, class, view},
};

use crate::{
    components::{
        BENCHMARKS_URL, CODE_BLOCK, CODE_CHIP, CTA_PRIMARY, CTA_SECONDARY, DEPLOY_URL, EYEBROW,
        GITHUB_URL, TEXT_LINK, card::card,
    },
    seo,
};

struct CompareRow {
    label: &'static str,
    stomatopod: &'static str,
    metrics_stack: &'static str,
    web_analytics: &'static str,
}

/// Same rows as README "Compared to common options". Keep them in lockstep.
const ROWS: &[CompareRow] = &[
    CompareRow {
        label: "Events with properties",
        stomatopod: "Yes",
        metrics_stack: "No (metrics only)",
        web_analytics: "Web events",
    },
    CompareRow {
        label: "Metrics / time series",
        stomatopod: "Yes, with rollups",
        metrics_stack: "Yes",
        web_analytics: "No",
    },
    CompareRow {
        label: "How data arrives",
        stomatopod: "Push: HTTP, OTLP, CSV/NDJSON, web tracker",
        metrics_stack: "Mostly pull (scrape)",
        web_analytics: "Web tracker, event API",
    },
    CompareRow {
        label: "Query language",
        stomatopod: "SQL",
        metrics_stack: "PromQL",
        web_analytics: "Dashboard filters, API",
    },
    CompareRow {
        label: "Alerts",
        stomatopod: "Built in (metric, event count, SQL)",
        metrics_stack: "Alertmanager or Grafana alerting",
        web_analytics: "Not the focus",
    },
    CompareRow {
        label: "Process model",
        stomatopod: "Single binary, embedded storage",
        metrics_stack: "Several services",
        web_analytics: "App + database",
    },
    CompareRow {
        label: "License",
        stomatopod: "AGPL-3.0",
        metrics_stack: "Apache-2.0 / AGPL-3.0",
        web_analytics: "AGPL (Plausible CE) / MIT (Umami)",
    },
];

const GOOD_FIT: [&str; 4] = [
    "You want events and metrics from apps, backends, scripts, or devices in one place you run yourself.",
    "You would rather push data (HTTP, OTLP, CSV) and ask questions in SQL than learn a new query language.",
    "You would rather not operate Postgres, ClickHouse, or a separate time-series database.",
    "One organization and one admin is enough, with many sources under that owner.",
];

const OTHER_FIT: [&str; 4] = [
    "You already scrape many Prometheus exporters and rely on PromQL dashboards.",
    "You only need web traffic numbers and are happy with Plausible CE or Umami.",
    "You need logs and traces as well as metrics, or a multi-tenant or hosted service.",
    "A specific license or an existing ecosystem matters more than the ops shape.",
];

const CELL: &str = "px-3.5 py-3 sm:px-4";
const LIST: &str = "list-disc pl-5 space-y-2 text-[13.5px] text-text-2 leading-relaxed";

#[page("/compare/", with(seo::COMPARE))]
pub async fn compare_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="mx-auto max-w-5xl px-4 sm:px-6 py-12 sm:py-16">
            <p class=(class!(EYEBROW, "mb-3"))>"Compare"</p>
            <h1 class="font-display font-bold text-3xl sm:text-4xl tracking-tight text-text-1 max-w-3xl leading-[1.15]">
                "One box instead of Prometheus + Grafana and a web analytics tool"
            </h1>
            <p class="mt-4 mb-8 text-text-2 text-[15px] leading-relaxed max-w-2xl">
                "Stomatopod is an AGPL-3.0 open source, self-hosted event and metrics platform. "
                <a class=(TEXT_LINK) href=(GITHUB_URL) target="_blank" rel="noopener noreferrer">"Source on GitHub"</a>
                ". Short orientation for self-hosters who would otherwise run a metrics stack next to a web analytics tool. The goal is to decide whether Stomatopod fits your box, not to rank products."
            </p>

            // Positioning
            card(
                title: Some("Events and metrics in one appliance"),
                <p class="text-[14px] text-text-2 leading-relaxed">
                    "Stomatopod stores named events with properties and numeric metric points side by side, and lets you query both with SQL. It has an appliance ops shape: one process, mount a volume, co-host on a small box. One org, many sources, you own the box. AGPL-3.0 licensed."
                </p>
                <p class="mt-3 text-[14px] text-text-2 leading-relaxed">
                    "HTTP and OpenTelemetry ingest, file import, and a cookieless web tracker. Console, REST API, OpenAPI, and the "
                    <code class=(CODE_CHIP)>"stoma"</code>
                    " CLI in a single binary. Storage is embedded (SQLite metadata, WAL, Parquet partitions) so you do not stand up Postgres, ClickHouse, or a time-series database next to it."
                </p>
                <p class="mt-3 text-[13px] text-muted-1 leading-relaxed">
                    "Sample idle RSS is about 40 MiB on the checked-in run. See "
                    <a class=(TEXT_LINK) href=(BENCHMARKS_URL) target="_blank" rel="noopener noreferrer">"BENCHMARKS.md"</a>
                    " for the host, methodology, and load ladder. Re-run "
                    <code class="text-text-2 text-[12px] font-mono">"mise run bench:memory"</code>
                    " on your machine."
                </p>
            )

            // Table
            <div class="mt-8">
                <h2 class="font-display font-bold text-xl sm:text-2xl tracking-tight text-text-1 mb-2">
                    "Side by side"
                </h2>
                <p class="text-muted-1 text-[13.5px] leading-relaxed mb-4 max-w-2xl">
                    "Numbers and feature sets move, and each peer has plugins and add-ons this table leaves out. Verify current docs for peers. Stomatopod figures come from "
                    <a class=(TEXT_LINK) href=(BENCHMARKS_URL) target="_blank" rel="noopener noreferrer">"BENCHMARKS.md"</a>
                    " and the project README."
                </p>
                <div class="overflow-x-auto rounded-xl border border-border-1 bg-surface-1 shadow-sm shadow-inner-hi">
                    <table class="w-full min-w-[44rem] text-left text-[13px] border-collapse">
                        <caption class="sr-only">
                            "Comparison of Stomatopod, Prometheus with Grafana, and Plausible CE or Umami"
                        </caption>
                        <thead>
                            <tr class="border-b border-border-1 text-muted-1 text-[11.5px] uppercase tracking-[0.08em]">
                                <th class=(class!(CELL, "font-semibold")) scope="col">"Criterion"</th>
                                <th class=(class!(CELL, "font-semibold text-text-1 bg-teal-soft")) scope="col">"Stomatopod"</th>
                                <th class=(class!(CELL, "font-semibold")) scope="col">"Prometheus + Grafana"</th>
                                <th class=(class!(CELL, "font-semibold")) scope="col">"Plausible CE / Umami"</th>
                            </tr>
                        </thead>
                        <tbody>
                            for row in ROWS {
                                <tr class="border-b border-border-1 last:border-b-0">
                                    <th class=(class!(CELL, "font-semibold text-text-1 whitespace-nowrap")) scope="row">
                                        (row.label)
                                    </th>
                                    <td class=(class!(CELL, "text-text-1 font-medium bg-teal-soft"))>(row.stomatopod)</td>
                                    <td class=(class!(CELL, "text-text-2"))>(row.metrics_stack)</td>
                                    <td class=(class!(CELL, "text-text-2"))>(row.web_analytics)</td>
                                </tr>
                            }
                        </tbody>
                    </table>
                </div>
            </div>

            // Fit / not-fit
            <div class="mt-10 grid gap-4 md:grid-cols-2">
                card(
                    title: Some("A good fit when"),
                    <ul class=(LIST)>
                        for item in GOOD_FIT {
                            <li>(item)</li>
                        }
                    </ul>
                )
                card(
                    title: Some("Another option may fit better when"),
                    <ul class=(LIST)>
                        for item in OTHER_FIT {
                            <li>(item)</li>
                        }
                    </ul>
                )
            </div>

            // First boot
            <div class="mt-10">
                card(
                    title: Some("First boot"),
                    <p class="text-[13.5px] text-text-2 leading-relaxed mb-3">
                        "Published image: "
                        <code class=(CODE_CHIP)>"ghcr.io/kkir/stomatopod:latest"</code>
                        ". Mount a volume at "
                        <code class=(CODE_CHIP)>"/app/data"</code>
                        " (or set "
                        <code class=(CODE_CHIP)>"STOMATOPOD_STORAGE__DATA_DIR"</code>
                        "). Then:"
                    </p>
                    <pre class=(CODE_BLOCK)>"export STOMATOPOD_AUTH__SECRET_KEY=\"$(openssl rand -hex 32)\"\nexport STOMATOPOD_ADMIN_PASSWORD=\"$(openssl rand -base64 24)\"\nexport STOMATOPOD_ADMIN_EMAIL=you@example.com\n\ndocker compose up -d"</pre>
                    <p class="mt-3 text-muted-1 text-[13px] leading-relaxed">
                        "Open http://localhost:8080, sign in with the admin password you set, create a source, and send it events or metrics (or paste the tracker snippet for a website). Platform notes (volumes, health probes, Fly, Railway, Kubernetes) are in "
                        <a class=(TEXT_LINK) href=(DEPLOY_URL) target="_blank" rel="noopener noreferrer">"DEPLOY.md"</a>
                        "."
                    </p>
                )
            </div>

            // Links
            <div class="mt-8 flex flex-wrap gap-3">
                <a class=(CTA_PRIMARY) href="/get-started/">"Get started"</a>
                <a class=(CTA_SECONDARY) href=(GITHUB_URL) target="_blank" rel="noopener noreferrer">"GitHub repository"</a>
                <a class=(CTA_SECONDARY) href=(DEPLOY_URL) target="_blank" rel="noopener noreferrer">"DEPLOY.md"</a>
                <a class=(CTA_SECONDARY) href=(BENCHMARKS_URL) target="_blank" rel="noopener noreferrer">"BENCHMARKS.md"</a>
            </div>
        </div>
    })
}
