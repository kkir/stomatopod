//! `/`: the console's shell layout and the sources list.
//!
//! This module is the root of the router: `sites/{source_id}/...` holds the
//! per-source pages, `keys` the organization's API keys and password, and
//! `docs` the bundled documentation.

use serde::Deserialize;
use stomatopod_api::{middleware::auth::Principal, routes::sites::build_site};
use stomatopod_core::{
    domain::site::{Site, SourceKind},
    query::pageviews::TimeRange,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        Body, Next, RouterBuilder, Slot,
        content::Form,
        error::{forbidden, see_other},
        layer, layout, module_router, page, request,
        response::Response,
    },
    tailwind,
    view::{View, attributes, component, view},
};
use ulid::Ulid;

use crate::{
    analytics::{Delta, sparkline, stat, thousands},
    api::{self, types::PageviewsResult},
    components::{
        button::button,
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
    },
    data,
    query::series::fill_time_buckets,
};

pub mod docs;
pub mod keys;
pub mod sites;

use sites::source_id;

/// The console's routes, rooted at `/`.
pub fn routes() -> RouterBuilder {
    module_router!()
}

/// Only dashboard users may use the console. The axum auth middleware records
/// who it admitted as a [`Principal`] request extension; a request without
/// one never passed it, and API keys are never dashboard users.
#[layer]
async fn dashboard_only(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response> {
    match request::extensions(cx).get::<Principal>() {
        Some(p) if p.is_dashboard() => next.run(cx, body).await,
        _ => Err(forbidden().into()),
    }
}

/// Main navigation: `(href, label)`.
const NAV: [(&str, &str); 3] = [("/", "Sources"), ("/keys", "API keys"), ("/docs", "Docs")];

#[layout]
async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    // The nav item whose section holds this page.
    let path = request::uri(cx).path();
    let section = NAV
        .iter()
        .rev()
        .map(|(href, _)| *href)
        .find(|href| *href == "/" || path == *href || path.starts_with(&format!("{href}/")))
        .unwrap_or("/");
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <meta name="robots" content="noindex, nofollow">
                <title>"Stomatopod"</title>
                <link rel="stylesheet" href=(tailwind::stylesheet!())>
                topcoat::runtime::script()
                crate::chart::script()
            </head>
            <body class="min-h-screen">
                <header class="border-b border-border">
                    <div class="mx-auto flex h-14 max-w-6xl items-center gap-6 px-4">
                        <a href="/" class="font-semibold tracking-tight">"Stomatopod"</a>
                        <nav
                            class="flex gap-4 text-sm text-muted-foreground"
                            aria-label="Main"
                        >
                            for (href, label) in NAV {
                                <a
                                    href=(href)
                                    class="hover:text-foreground aria-[current=page]:text-foreground"
                                    if section == href {
                                        aria-current="page"
                                    }
                                >
                                    (label)
                                </a>
                            }
                        </nav>
                        <form method="post" action="/logout" class="ml-auto">
                            <button
                                type="submit"
                                class="text-sm text-muted-foreground hover:text-foreground"
                            >
                                "Sign out"
                            </button>
                        </form>
                    </div>
                </header>
                <main class="mx-auto max-w-6xl px-4 py-8">(slot)</main>
            </body>
        </html>
    })
}

#[page]
async fn sources_page(cx: &Cx) -> Result<impl View> {
    Ok(view! { sources_view(form: NewSource::default(), error: None) })
}

/// The "Add source" form.
#[derive(Deserialize, Default, Clone)]
struct NewSource {
    name: String,
    kind: String,
    #[serde(default)]
    domain: String,
}

impl NewSource {
    /// Check the form and build the source, or say what is wrong.
    fn build(&self, org_id: Ulid) -> std::result::Result<Site, &'static str> {
        let name = self.name.trim();
        let domain = self.domain.trim();
        let kind = SourceKind::parse(&self.kind).ok_or("Choose a kind.")?;
        if name.is_empty() {
            return Err("Name is required.");
        }
        if name.len() > 100 {
            return Err("Name must be at most 100 characters.");
        }
        if kind == SourceKind::Web && domain.is_empty() {
            return Err("Web sources need a domain.");
        }
        Ok(build_site(
            org_id,
            kind,
            domain.into(),
            name.into(),
            "UTC".into(),
        ))
    }
}

/// Create a source, then open it. Invalid input re-renders the form.
#[page(POST)]
async fn create_source(cx: &Cx, Form(form): Form<NewSource>) -> Result<impl View> {
    let org = data::org_id(cx).await?;
    let error = match form.build(org) {
        Ok(site) => {
            data::state(cx).meta.create_site(&site).await?;
            return Err(see_other(source_id::url(site.id, "")).into());
        }
        Err(e) => e,
    };
    Ok(view! { sources_view(form: form, error: Some(error)) })
}

#[component]
async fn sources_view(cx: &Cx, form: NewSource, error: Option<&'static str>) -> Result<impl View> {
    let sources = data::sources(cx).await?;
    let kind = if form.kind.is_empty() {
        "http".to_string()
    } else {
        form.kind.clone()
    };
    Ok(view! {
        <h1 class="mb-6 text-2xl font-semibold tracking-tight">"Sources"</h1>
        if sources.is_empty() {
            <p class="text-muted-foreground">
                "No sources yet. Add one below to start sending data."
            </p>
        } else {
            <ul class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                for s in sources {
                    <li>
                        <a
                            href=(source_id::url(s.id, ""))
                            class="block rounded-xl focus-visible:outline-2 focus-visible:outline-ring"
                        >
                            card(
                                attrs: attributes! { class="h-full" },
                                card_header(
                                    card_title((&s.name))
                                    card_description(
                                        (s.kind.as_str())
                                        if !s.domain.is_empty() {
                                            " · "
                                            (&s.domain)
                                        }
                                    )
                                )
                                card_content(source_summary(site: s.clone()))
                            )
                        </a>
                    </li>
                }
            </ul>
        }
        <div class="mt-10 max-w-xl">
            card(
                card_header(
                    card_title("Add source")
                    card_description(
                        "A source is anything that sends events or metrics: a service, a script, a device or a website."
                    )
                )
                card_content(
                    <form method="post" class="grid gap-4">
                        if let Some(error) = error {
                            <p role="alert" class="text-sm text-destructive">(error)</p>
                        }
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="source-name" }, "Name")
                            input(
                                attrs: attributes! {
                                    id="source-name"
                                    name="name"
                                    required=(true)
                                    maxlength="100"
                                    value=(&form.name)
                                }
                            )
                        </div>
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="source-kind" }, "Kind")
                            <select
                                id="source-kind"
                                name="kind"
                                class="h-9 rounded-md border border-input bg-transparent px-3 text-sm"
                            >
                                for (value, text) in KINDS {
                                    <option value=(value) selected=(value == kind.as_str())>
                                        (text)
                                    </option>
                                }
                            </select>
                        </div>
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="source-domain" }, "Domain")
                            input(
                                attrs: attributes! {
                                    id="source-domain"
                                    name="domain"
                                    placeholder="example.com"
                                    value=(&form.domain)
                                    aria-describedby="source-domain-hint"
                                }
                            )
                            <p
                                id="source-domain-hint"
                                class="text-sm text-muted-foreground"
                            >
                                "Required for websites, optional otherwise."
                            </p>
                        </div>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Add source")
                        </div>
                    </form>
                )
            )
        </div>
    })
}

/// The last seven days of a source at a glance: traffic for websites,
/// volume for everything else.
#[component]
async fn source_summary(cx: &Cx, site: Site) -> Result<impl View> {
    let mut stats: Vec<(&'static str, String, Option<Delta>)> = Vec::new();
    let mut spark = Vec::new();
    if site.kind == SourceKind::Web {
        let pv: PageviewsResult = api::get(
            cx,
            &format!("/api/v1/sites/{}/pageviews?range=7d&compare=1", site.id),
        )
        .await?;
        let prev = pv.comparison.as_deref();
        stats.push((
            "Pageviews",
            thousands(pv.total_pageviews),
            prev.and_then(|p| Delta::between(pv.total_pageviews, p.total_pageviews)),
        ));
        stats.push((
            "Sessions",
            thousands(pv.total_sessions),
            prev.and_then(|p| Delta::between(pv.total_sessions, p.total_sessions)),
        ));
        spark = fill_time_buckets(&pv.buckets, &TimeRange::from_label("7d"))
            .iter()
            .map(|b| b.pageviews as f64)
            .collect();
    } else {
        let week = (chrono::Utc::now() - chrono::Duration::days(7)).to_rfc3339();
        let r = data::sql(
            cx,
            site.id,
            &format!(
                "SELECT (SELECT count(*) FROM events WHERE timestamp >= '{week}') AS e, \
                 (SELECT count(*) FROM metrics WHERE timestamp >= '{week}') AS p"
            ),
            1,
        )
        .await?;
        let n = |k: &str| {
            r.rows
                .first()
                .and_then(|row| row.get(k)?.as_u64())
                .unwrap_or(0)
        };
        stats.push(("Events", thousands(n("e")), None));
        stats.push(("Metric points", thousands(n("p")), None));
    }
    Ok(view! {
        <div class="grid grid-cols-2 gap-3">
            for (label, value, delta) in stats {
                stat(label: label.to_string(), value: value, delta: delta)
            }
        </div>
        <div class="mt-3 flex items-center justify-between gap-2 text-xs text-muted-foreground">
            "Last 7 days"
            sparkline(points: spark)
        </div>
    })
}

const KINDS: [(&str, &str); 4] = [
    ("http", "HTTP API (events and metrics)"),
    ("otlp", "OpenTelemetry (OTLP metrics)"),
    ("web", "Website (browser tracker)"),
    ("file", "File upload"),
];
