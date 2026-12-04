//! The traffic overview of a website source: headline numbers, the visits
//! chart, breakdowns by page, referrer, location and technology, CSV exports
//! and the tracker snippet.

use chrono::Duration;
use stomatopod_core::domain::site::Site;
use topcoat::{
    Result,
    context::Cx,
    view::{View, component, view},
};

use super::{
    Delta, Row, breakdown, filter_bar, fold_filter, range_bar, stat, tabbed_card, thousands,
};
use crate::{
    api::{
        self,
        types::{EntryPages, ExitPages, PageviewsResult, TopList},
    },
    chart::{Kind, Series, chart},
    components::card::{card, card_content, card_description, card_header, card_title},
    console::sites::source_id::url,
    data,
    query::{
        DashQuery, Params,
        series::{fill_time_buckets, range_from_query},
    },
};

/// `/api/v1/sites/{id}/{endpoint}` with this view's range and filters.
pub fn api_url(site: &Site, endpoint: &str, params: &Params, extra: &[(&str, &str)]) -> String {
    let mut p = params.api();
    for (k, v) in extra {
        p = p.with(k, v);
    }
    p.href(&format!("/api/v1/sites/{}/{endpoint}", site.id))
}

/// A sub-tab selected by `key` in the URL: `(value, label, endpoint)`.
type Dim = (&'static str, &'static str, &'static str);

fn pick(params: &Params, key: &str, dims: &'static [Dim]) -> Dim {
    let v = params.get(key);
    dims.iter()
        .copied()
        .find(|d| Some(d.0) == v)
        .unwrap_or(dims[0])
}

fn tabs(
    params: &Params,
    path: &str,
    key: &str,
    dims: &[Dim],
    active: Dim,
) -> Vec<(String, String, bool)> {
    dims.iter()
        .enumerate()
        .map(|(i, d)| {
            let href = if i == 0 {
                params.without(key)
            } else {
                params.with(key, d.0)
            };
            (d.1.to_string(), href.href(path), d.0 == active.0)
        })
        .collect()
}

const PAGES: [Dim; 3] = [
    ("top", "Top", "top-pages"),
    ("entry", "Entry", "top-entry-pages"),
    ("exit", "Exit", "top-exit-pages"),
];
const LOCATIONS: [Dim; 2] = [
    ("countries", "Countries", "top-countries"),
    ("regions", "Regions", "top-regions"),
];
const TECH: [Dim; 3] = [
    ("devices", "Devices", "top-devices"),
    ("browsers", "Browsers", "top-browsers"),
    ("os", "OS", "top-os"),
];

/// Filter field of a breakdown endpoint.
fn field_of(endpoint: &str) -> &'static str {
    match endpoint {
        "top-referrers" => "referrer",
        "top-countries" => "country",
        "top-regions" => "region",
        "top-devices" => "device_type",
        "top-browsers" => "browser",
        "top-os" => "os",
        _ => "url",
    }
}

fn header_of(endpoint: &str) -> &'static str {
    match endpoint {
        "top-referrers" => "Source",
        "top-countries" => "Country",
        "top-regions" => "Region",
        "top-devices" => "Device",
        "top-browsers" => "Browser",
        "top-os" => "OS",
        _ => "Page",
    }
}

const EMPTY: &str = "Nothing in this range. Try a wider range or remove a filter.";

/// Rows of a top list. Pages count views; everything else counts visitors.
async fn top_rows(cx: &Cx, site: &Site, params: &Params, endpoint: &str) -> Result<Vec<Row>> {
    let list: TopList = api::get(cx, &api_url(site, endpoint, params, &[("spark", "1")])).await?;
    let views = endpoint == "top-pages";
    Ok(list
        .rows
        .into_iter()
        .map(|r| Row {
            value: r.value,
            count: if views { r.pageviews } else { r.sessions },
            pct: r.pct,
            extra: None,
            spark: r.spark,
        })
        .collect())
}

#[component]
pub async fn overview(cx: &Cx, site: Site) -> Result<impl View> {
    let params = Params::current(cx);
    let path = url(site.id, "");
    fold_filter(&params, &path)?;
    let q = DashQuery::from_params(&params);

    let pv: PageviewsResult = api::get(cx, &api_url(&site, "pageviews", &params, &[])).await?;
    let range = range_from_query(&q);
    let dense = fill_time_buckets(&pv.buckets, &range);
    let mut series = vec![
        Series {
            label: "Pageviews".into(),
            points: dense.iter().map(|b| (b.ts, b.pageviews as f64)).collect(),
        },
        Series {
            label: "Sessions".into(),
            points: dense.iter().map(|b| (b.ts, b.sessions as f64)).collect(),
        },
    ];
    if let Some(prev) = &pv.comparison {
        // Lay the previous period over this one, bucket by bucket.
        let prev_dense = fill_time_buckets(&prev.buckets, &range.previous());
        series.push(Series {
            label: "Pageviews, previous period".into(),
            points: dense
                .iter()
                .zip(&prev_dense)
                .map(|(b, p)| (b.ts, p.pageviews as f64))
                .collect(),
        });
    }
    let prev = pv.comparison.as_deref();
    let stats = vec![
        (
            "Pageviews",
            thousands(pv.total_pageviews),
            prev.and_then(|p| Delta::between(pv.total_pageviews, p.total_pageviews)),
        ),
        (
            "Sessions",
            thousands(pv.total_sessions),
            prev.and_then(|p| Delta::between(pv.total_sessions, p.total_sessions)),
        ),
        ("Bounce rate", format!("{:.1}%", pv.bounce_rate), None),
        ("Average visit", super::duration(pv.avg_duration_secs), None),
    ];
    let span = range.end - range.start;
    let chart_label = format!(
        "Pageviews and sessions{}",
        if span > Duration::days(1) {
            " over time"
        } else {
            ""
        }
    );

    let pages = pick(&params, "pages", &PAGES);
    let page_rows: Vec<Row> = match pages.0 {
        "entry" => {
            let list: EntryPages = api::get(cx, &api_url(&site, pages.2, &params, &[])).await?;
            list.rows
                .into_iter()
                .map(|r| Row {
                    value: r.url,
                    count: r.sessions,
                    pct: r.pct,
                    extra: Some(format!("{:.0}%", r.bounce_rate)),
                    spark: None,
                })
                .collect()
        }
        "exit" => {
            let list: ExitPages = api::get(cx, &api_url(&site, pages.2, &params, &[])).await?;
            list.rows
                .into_iter()
                .map(|r| Row {
                    value: r.url,
                    count: r.exits,
                    pct: r.pct,
                    extra: Some(format!("{:.0}%", r.exit_rate)),
                    spark: None,
                })
                .collect()
        }
        _ => top_rows(cx, &site, &params, pages.2).await?,
    };
    let (page_count, page_extra) = match pages.0 {
        "entry" => ("Visits", Some("Bounce".to_string())),
        "exit" => ("Exits", Some("Exit rate".to_string())),
        _ => ("Views", None),
    };
    let referrers = top_rows(cx, &site, &params, "top-referrers").await?;
    let location = pick(&params, "loc", &LOCATIONS);
    let location_rows = top_rows(cx, &site, &params, location.2).await?;
    let tech = pick(&params, "tech", &TECH);
    let tech_rows = top_rows(cx, &site, &params, tech.2).await?;

    let csv = |endpoint: &str| api_url(&site, endpoint, &params, &[("format", "csv")]);
    let csv_events = csv("export/events");
    let csv_sessions = csv("export/sessions");
    let csv_pageviews = csv("pageviews");
    let csv_pages = csv(pages.2);
    let csv_referrers = csv("top-referrers");
    let csv_location = csv(location.2);
    let csv_tech = csv(tech.2);
    let no_data = pv.total_pageviews == 0 && q.filters.is_empty();
    let snippet = format!(
        "<script defer src=\"{}/tracker.js\" data-site=\"{}\"></script>",
        data::state(cx).config.public_base_url(),
        site.public_key
    );
    Ok(view! {
        <div class="mb-4 flex flex-wrap items-center justify-between gap-3">
            range_bar(params: params.clone(), path: path.clone())
            <details class="relative">
                <summary
                    class="cursor-pointer list-none text-sm text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                >
                    "Export CSV"
                </summary>
                <ul
                    class="absolute right-0 z-10 mt-2 grid w-44 gap-1 rounded-md border border-border bg-popover p-2 text-sm shadow-sm"
                >
                    <li><a class="block rounded px-2 py-1 hover:bg-muted" href=(csv_events)>"Events"</a></li>
                    <li><a class="block rounded px-2 py-1 hover:bg-muted" href=(csv_sessions)>"Sessions"</a></li>
                    <li><a class="block rounded px-2 py-1 hover:bg-muted" href=(csv_pageviews)>"Pageviews by time"</a></li>
                </ul>
            </details>
        </div>
        filter_bar(params: params.clone(), path: path.clone())
        if no_data {
            <div class="mb-6">
                install(snippet: snippet.clone(), domain: site.domain.clone(), hero: true)
            </div>
        }
        card(
            card_content(
                <div class="grid grid-cols-2 gap-6 md:grid-cols-4">
                    for (label, value, delta) in stats {
                        stat(label: label.to_string(), value: value, delta: delta)
                    }
                </div>
                <div class="mt-6 border-t border-border pt-6">
                    chart(series: series, kind: Kind::Line, label: chart_label)
                    <p class="mt-2 text-right text-xs text-muted-foreground">"Times in your time zone; days run midnight to midnight UTC."</p>
                </div>
            )
        )
        <div class="mt-6 grid gap-6 md:grid-cols-2">
            tabbed_card(
                title: "Pages".to_string(),
                tabs: tabs(&params, &path, "pages", &PAGES, pages),
                csv: Some(csv_pages),
                breakdown(
                    rows: page_rows,
                    value_header: "Page".to_string(),
                    count_header: page_count.to_string(),
                    extra_header: page_extra,
                    field: Some("url".to_string()),
                    params: params.clone(),
                    path: path.clone(),
                    empty: EMPTY.to_string()
                )
            )
            tabbed_card(
                title: "Sources".to_string(),
                tabs: Vec::new(),
                csv: Some(csv_referrers),
                breakdown(
                    rows: referrers,
                    value_header: "Source".to_string(),
                    count_header: "Visitors".to_string(),
                    field: Some("referrer".to_string()),
                    params: params.clone(),
                    path: path.clone(),
                    empty: EMPTY.to_string()
                )
            )
            tabbed_card(
                title: "Locations".to_string(),
                tabs: tabs(&params, &path, "loc", &LOCATIONS, location),
                csv: Some(csv_location),
                breakdown(
                    rows: location_rows,
                    value_header: header_of(location.2).to_string(),
                    count_header: "Visitors".to_string(),
                    field: Some(field_of(location.2).to_string()),
                    params: params.clone(),
                    path: path.clone(),
                    empty: EMPTY.to_string()
                )
            )
            tabbed_card(
                title: "Technology".to_string(),
                tabs: tabs(&params, &path, "tech", &TECH, tech),
                csv: Some(csv_tech),
                breakdown(
                    rows: tech_rows,
                    value_header: header_of(tech.2).to_string(),
                    count_header: "Visitors".to_string(),
                    field: Some(field_of(tech.2).to_string()),
                    params: params.clone(),
                    path: path.clone(),
                    empty: EMPTY.to_string()
                )
            )
        </div>
        if !no_data {
            <div class="mt-6">
                install(snippet: snippet, domain: site.domain.clone(), hero: false)
            </div>
        }
    })
}

/// The tracker snippet. As a `hero` it is the first thing on an empty site;
/// otherwise it sits folded at the bottom.
#[component]
pub async fn install(cx: &Cx, snippet: String, domain: String, hero: bool) -> Result<impl View> {
    Ok(view! {
        if hero {
            card(
                card_header(
                    card_title("Start collecting")
                    card_description(
                        "No pageviews yet. Add this line to the "
                        <code class="font-mono">"<head>"</code>
                        " of every page on "
                        (if domain.is_empty() { "your site".to_string() } else { domain.clone() })
                        ", and visits appear here within seconds."
                    )
                )
                card_content(snippet_block(snippet: snippet.clone()))
            )
        } else {
            <details class="rounded-xl border border-border px-6 py-4">
                <summary class="cursor-pointer text-sm font-medium">"Tracker snippet"</summary>
                <div class="mt-3">snippet_block(snippet: snippet.clone())</div>
            </details>
        }
    })
}

#[component]
async fn snippet_block(cx: &Cx, snippet: String) -> Result<impl View> {
    Ok(view! {
        <pre class="overflow-x-auto rounded-md bg-muted p-3 font-mono text-sm"><code>(&snippet)</code></pre>
        <p class="mt-2 text-sm text-muted-foreground">
            <code class="font-mono">"data-site"</code>
            " is this source's public key, safe to publish. Custom events: "
            <code class="font-mono">"stomatopod(\"event\", \"signup\")"</code>
            ". See "
            <a class="underline" href="/docs#installing-the-browser-tracker">"Docs"</a>
            "."
        </p>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_tabs() {
        let p = Params::parse("pages=exit&loc=bogus");
        assert_eq!(pick(&p, "pages", &PAGES).0, "exit");
        assert_eq!(pick(&p, "loc", &LOCATIONS).0, "countries");
        let t = tabs(&p, "/s", "pages", &PAGES, pick(&p, "pages", &PAGES));
        assert_eq!(t[0].1, "/s?loc=bogus");
        assert!(t[2].2);
    }
}
