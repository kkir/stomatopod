use dioxus::prelude::*;
use stomatopod_ui::card::Card;

use crate::components::benchmarks::BENCHMARKS_URL;
use crate::components::page_head::PageHead;
use crate::routes::Route;
use crate::seo;

const GITHUB_URL: &str = "https://github.com/kkir/stomatopod";
const DEPLOY_URL: &str = "https://github.com/kkir/stomatopod/blob/main/DEPLOY.md";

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

#[component]
pub fn Compare() -> Element {
    rsx! {
        PageHead { meta: seo::COMPARE }

        div { class: "mx-auto max-w-5xl px-4 sm:px-6 py-12 sm:py-16",
            p { class: "text-teal-hi text-[12px] font-semibold uppercase tracking-[0.16em] mb-3",
                "Compare"
            }
            h1 { class: "font-display font-bold text-3xl sm:text-4xl tracking-tight text-text-1 max-w-3xl leading-[1.15]",
                "One box instead of Prometheus + Grafana and a web analytics tool"
            }
            p { class: "mt-4 text-text-2 text-[15px] leading-relaxed max-w-2xl",
                "Stomatopod is an AGPL-3.0 open source, self-hosted event and metrics platform. "
                a {
                    class: "text-teal-hi hover:underline",
                    href: "{GITHUB_URL}",
                    target: "_blank",
                    rel: "noopener noreferrer",
                    "Source on GitHub"
                }
                ". Short orientation for self-hosters who would otherwise run a metrics stack next to a web analytics tool. The goal is to decide whether Stomatopod fits your box, not to rank products."
            }

            // Positioning
            Card {
                title: "Events and metrics in one appliance".to_string(),
                p { class: "text-[14px] text-text-2 leading-relaxed",
                    "Stomatopod stores named events with properties and numeric metric points side by side, and lets you query both with SQL. It has an appliance ops shape: one process, mount a volume, co-host on a small box. One org, many sources, you own the box. AGPL-3.0 licensed."
                }
                p { class: "mt-3 text-[14px] text-text-2 leading-relaxed",
                    "HTTP and OpenTelemetry ingest, file import, and a cookieless web tracker. Console, REST API, OpenAPI, and the "
                    code { class: "bg-black/40 rounded px-1 py-0.5 font-mono text-[12px]", "stoma" }
                    " CLI in a single binary. Storage is embedded (SQLite metadata, WAL, Parquet partitions) so you do not stand up Postgres, ClickHouse, or a time-series database next to it."
                }
                p { class: "mt-3 text-[13px] text-muted-1 leading-relaxed",
                    "Sample idle RSS is about 40 MiB on the checked-in run. See "
                    a {
                        class: "text-teal-hi hover:underline",
                        href: "{BENCHMARKS_URL}",
                        target: "_blank",
                        rel: "noopener noreferrer",
                        "BENCHMARKS.md"
                    }
                    " for the host, methodology, and load ladder. Re-run "
                    code { class: "text-text-2 text-[12px] font-mono", "mise run bench:memory" }
                    " on your machine."
                }
            }

            // Table
            div { class: "mt-8",
                h2 { class: "font-display font-bold text-xl sm:text-2xl tracking-tight text-text-1 mb-2",
                    "Side by side"
                }
                p { class: "text-muted-1 text-[13.5px] leading-relaxed mb-4 max-w-2xl",
                    "Numbers and feature sets move, and each peer has plugins and add-ons this table leaves out. Verify current docs for peers. Stomatopod figures come from "
                    a {
                        class: "text-teal-hi hover:underline",
                        href: "{BENCHMARKS_URL}",
                        target: "_blank",
                        rel: "noopener noreferrer",
                        "BENCHMARKS.md"
                    }
                    " and the project README."
                }
                div { class: "overflow-x-auto rounded-xl border border-border-1 bg-surface-1 shadow-sm shadow-inner-hi",
                    table { class: "w-full min-w-[44rem] text-left text-[13px] border-collapse",
                        caption { class: "sr-only",
                            "Comparison of Stomatopod, Prometheus with Grafana, and Plausible CE or Umami"
                        }
                        thead {
                            tr { class: "border-b border-border-1 text-muted-1 text-[11.5px] uppercase tracking-[0.08em]",
                                th { class: "px-3.5 py-3 sm:px-4 font-semibold", scope: "col", "Criterion" }
                                th { class: "px-3.5 py-3 sm:px-4 font-semibold text-text-1 bg-teal-soft", scope: "col",
                                    "Stomatopod"
                                }
                                th { class: "px-3.5 py-3 sm:px-4 font-semibold", scope: "col", "Prometheus + Grafana" }
                                th { class: "px-3.5 py-3 sm:px-4 font-semibold", scope: "col", "Plausible CE / Umami" }
                            }
                        }
                        tbody {
                            for (i, row) in ROWS.iter().enumerate() {
                                tr {
                                    key: "{row.label}",
                                    class: if i + 1 == ROWS.len() {
                                        ""
                                    } else {
                                        "border-b border-border-1"
                                    },
                                    th { class: "px-3.5 py-3 sm:px-4 font-semibold text-text-1 whitespace-nowrap", scope: "row",
                                        "{row.label}"
                                    }
                                    td { class: "px-3.5 py-3 sm:px-4 text-text-1 font-medium bg-teal-soft",
                                        "{row.stomatopod}"
                                    }
                                    td { class: "px-3.5 py-3 sm:px-4 text-text-2", "{row.metrics_stack}" }
                                    td { class: "px-3.5 py-3 sm:px-4 text-text-2", "{row.web_analytics}" }
                                }
                            }
                        }
                    }
                }
            }

            // Fit / not-fit
            div { class: "mt-10 grid gap-4 md:grid-cols-2",
                Card {
                    title: "A good fit when".to_string(),
                    ul { class: "list-disc pl-5 space-y-2 text-[13.5px] text-text-2 leading-relaxed",
                        li { "You want events and metrics from apps, backends, scripts, or devices in one place you run yourself." }
                        li { "You would rather push data (HTTP, OTLP, CSV) and ask questions in SQL than learn a new query language." }
                        li { "You would rather not operate Postgres, ClickHouse, or a separate time-series database." }
                        li { "One organization and one admin is enough, with many sources under that owner." }
                    }
                }
                Card {
                    title: "Another option may fit better when".to_string(),
                    ul { class: "list-disc pl-5 space-y-2 text-[13.5px] text-text-2 leading-relaxed",
                        li { "You already scrape many Prometheus exporters and rely on PromQL dashboards." }
                        li { "You only need web traffic numbers and are happy with Plausible CE or Umami." }
                        li { "You need logs and traces as well as metrics, or a multi-tenant or hosted service." }
                        li { "A specific license or an existing ecosystem matters more than the ops shape." }
                    }
                }
            }

            // First boot
            div { class: "mt-10",
                Card {
                    title: "First boot".to_string(),
                    p { class: "text-[13.5px] text-text-2 leading-relaxed mb-3",
                        "Published image: "
                        code { class: "bg-black/40 rounded px-1 py-0.5 font-mono text-[12px]", "ghcr.io/kkir/stomatopod:latest" }
                        ". Mount a volume at "
                        code { class: "bg-black/40 rounded px-1 py-0.5 font-mono text-[12px]", "/app/data" }
                        " (or set "
                        code { class: "bg-black/40 rounded px-1 py-0.5 font-mono text-[12px]", "STOMATOPOD_STORAGE__DATA_DIR" }
                        "). Then:"
                    }
                    pre { class: "bg-black/40 rounded-lg p-3 sm:p-4 overflow-x-auto text-[12.5px] font-mono text-text-2 leading-relaxed",
                        "export STOMATOPOD_AUTH__SECRET_KEY=\"$(openssl rand -hex 32)\"\n\
                         export STOMATOPOD_ADMIN_PASSWORD=\"$(openssl rand -base64 24)\"\n\
                         export STOMATOPOD_ADMIN_EMAIL=you@example.com\n\
                         \n\
                         docker compose up -d"
                    }
                    p { class: "mt-3 text-muted-1 text-[13px] leading-relaxed",
                        "Open http://localhost:8080, sign in with the admin password you set, create a source, and send it events or metrics (or paste the tracker snippet for a website). Platform notes (volumes, health probes, Fly, Railway, Kubernetes) are in "
                        a {
                            class: "text-teal-hi hover:underline",
                            href: "{DEPLOY_URL}",
                            target: "_blank",
                            rel: "noopener noreferrer",
                            "DEPLOY.md"
                        }
                        "."
                    }
                }
            }

            // Links
            div { class: "mt-8 flex flex-wrap gap-3",
                Link {
                    class: "inline-flex items-center px-[18px] py-2.5 rounded-[10px] text-[14px] font-semibold bg-grad-btn text-[#032621] shadow-glow no-underline",
                    to: Route::GetStarted {},
                    "Get started"
                }
                a {
                    class: "inline-flex items-center px-[18px] py-2.5 rounded-[10px] text-[14px] font-semibold border border-border-2 text-text-1 no-underline",
                    href: "{GITHUB_URL}",
                    target: "_blank",
                    rel: "noopener noreferrer",
                    "GitHub repository"
                }
                a {
                    class: "inline-flex items-center px-[18px] py-2.5 rounded-[10px] text-[14px] font-semibold border border-border-2 text-text-1 no-underline",
                    href: "{DEPLOY_URL}",
                    target: "_blank",
                    rel: "noopener noreferrer",
                    "DEPLOY.md"
                }
                a {
                    class: "inline-flex items-center px-[18px] py-2.5 rounded-[10px] text-[14px] font-semibold border border-border-2 text-text-1 no-underline",
                    href: "{BENCHMARKS_URL}",
                    target: "_blank",
                    rel: "noopener noreferrer",
                    "BENCHMARKS.md"
                }
            }
        }
    }
}
