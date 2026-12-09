use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, class, component, view},
};

use crate::{
    components::{
        CTA_PRIMARY, CTA_SECONDARY, EYEBROW, GITHUB_URL, benchmarks::benchmark_strip, card::card,
        mascot::hero_mascot,
    },
    seo,
};

/// Value propositions: `(title, body)`.
const VALUES: [(&str, &str); 4] = [
    (
        "Any source",
        "JSON events and metric points over HTTP, OTLP over HTTP or gRPC, CSV and NDJSON import, and a cookieless web tracker.",
    ),
    (
        "SQL and rollups",
        "Read-only SQL over your events and metrics, with 1-minute and 1-hour rollups so long ranges stay fast.",
    ),
    (
        "One binary",
        "Ingest, storage, console, JSON API, and alert workers in a single process. Mount a volume and go.",
    ),
    (
        "API + CLI",
        "OpenAPI, the stoma CLI, saved queries, and alerts on metrics, event counts, or any SQL value.",
    ),
];

#[page("/", with(seo::HOME))]
pub async fn home_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        // Hero
        <section class="relative overflow-hidden border-b border-border-1">
            // Soft brand glow behind the headline
            <div class="pointer-events-none absolute inset-0 -z-0" aria-hidden="true">
                <div class="absolute -top-24 left-1/2 h-72 w-[36rem] -translate-x-1/2 rounded-full bg-teal/15 blur-3xl"></div>
                <div class="absolute bottom-0 right-0 h-56 w-56 rounded-full bg-violet/10 blur-3xl"></div>
            </div>
            <div class="relative mx-auto max-w-5xl px-4 sm:px-6 pt-12 sm:pt-20 pb-14 sm:pb-20 grid gap-10 lg:gap-12 lg:grid-cols-[minmax(0,1fr)_minmax(14rem,20rem)] items-center">
                <div>
                    <p class=(class!(EYEBROW, "mb-4"))>"Self-hosted event and metrics platform"</p>
                    <h1 class="font-display font-bold text-[2.25rem] sm:text-5xl lg:text-[3.25rem] tracking-tight text-text-1 max-w-2xl leading-[1.1]">
                        "Your events and metrics, on your own box"
                    </h1>
                    <p class="mt-5 text-text-2 text-base sm:text-lg leading-relaxed max-w-xl">
                        "Send events and metrics from apps, backends, scripts and devices over HTTP, OpenTelemetry or CSV. Query them with SQL, chart them, and alert on them. One light binary with embedded storage. AGPL-3.0 licensed."
                    </p>
                    <div class="mt-8 flex flex-wrap items-center gap-3">
                        <a class=(CTA_PRIMARY) href="/get-started/">"Get started"</a>
                        <a class=(CTA_SECONDARY) href="/features/">"See features"</a>
                        <a
                            class="inline-flex items-center gap-1.5 px-3 py-2.5 text-[14px] font-semibold text-muted-1 hover:text-teal-hi no-underline"
                            href=(GITHUB_URL)
                            target="_blank"
                            rel="noopener noreferrer"
                        >
                            "View on GitHub →"
                        </a>
                    </div>
                </div>
                <div class="flex justify-center lg:justify-end order-first lg:order-none">
                    hero_mascot()
                </div>
            </div>
        </section>

        // Resource benchmarks (idle / load / RPS)
        benchmark_strip()

        // Value props
        <section class="mx-auto max-w-5xl px-4 sm:px-6 py-14 sm:py-16">
            <h2 class="font-display font-bold text-xl sm:text-2xl tracking-tight text-text-1 mb-2">
                "Built for operators and agents"
            </h2>
            <p class="text-muted-1 text-[14px] mb-8 max-w-2xl">
                "A single-owner appliance: one org, one admin, many sources. No external database required."
            </p>
            <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                #[key(title)]
                for (title, body) in VALUES {
                    value_card(title: title, body: body)
                }
            </div>
        </section>

        // Operator orientation
        <section class="border-t border-border-1 bg-bg-2/20">
            <div class="mx-auto max-w-5xl px-4 sm:px-6 py-14 sm:py-16">
                <p class=(class!(EYEBROW, "mb-3"))>"Compare"</p>
                <h2 class="font-display font-bold text-xl sm:text-2xl tracking-tight text-text-1">
                    "One box instead of a stack"
                </h2>
                <p class="mt-3 text-text-2 text-[15px] leading-relaxed max-w-2xl">
                    "Where you might run Prometheus and Grafana for metrics next to Plausible or Umami for web traffic, Stomatopod keeps events and metrics in one place: one process, one volume, SQL on top."
                </p>
                <div class="mt-6">
                    <a class=(CTA_SECONDARY) href="/compare/">"How it compares →"</a>
                </div>
            </div>
        </section>

        // Bottom CTA
        <section class="border-t border-border-1 bg-bg-2/30">
            <div class="mx-auto max-w-5xl px-4 sm:px-6 py-14 text-center">
                <h2 class="font-display font-bold text-xl sm:text-2xl tracking-tight text-text-1">
                    "Run it on your own hardware"
                </h2>
                <p class="mt-3 text-muted-1 text-[14px] max-w-lg mx-auto">
                    "Docker Compose or a release binary. Your data stays on your disk, without a heavy data stack."
                </p>
                <div class="mt-6 flex flex-wrap justify-center gap-3">
                    <a class=(CTA_PRIMARY) href="/get-started/">"Install Stomatopod"</a>
                    <a class=(CTA_SECONDARY) href=(GITHUB_URL) target="_blank" rel="noopener noreferrer">
                        "Star on GitHub"
                    </a>
                </div>
            </div>
        </section>
    })
}

#[component]
async fn value_card(cx: &Cx, title: &str, body: &str) -> Result<impl View> {
    Ok(view! {
        card(
            <h3 class="text-text-1 text-[15px] font-semibold tracking-tight mb-2">(title)</h3>
            <p class="text-muted-1 text-[13px] leading-relaxed">(body)</p>
        )
    })
}
