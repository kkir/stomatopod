//! `/sites/{source_id}/alerts`: alerts on web traffic, any metric, event
//! counts or a SQL value, sent to the source's notification destinations
//! (set under Settings).
//!
//! The "New alert" card switches between alert families with
//! `?new=traffic|metric|events|sql`, so each form only shows its own fields.

use chrono::{Duration, Utc};
use http::Method;
use serde::Deserialize;
use serde_json::json;
use stomatopod_core::domain::site::SourceKind;
use stomatopod_core::query::pageviews::TimeRange;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page, query_params},
    view::{View, attributes, view},
};

use super::{Tab, source_id, url};
use crate::{
    analytics::SELECT,
    api::{
        self,
        types::{AlertsList, ChannelsList, CreateAlertBody, TagFilterBody},
    },
    components::{
        button::{ButtonSize, ButtonVariant, button},
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
        textarea::textarea,
    },
    data,
};

/// Web traffic kinds: `(kind, label, what the threshold measures, default)`.
const TRAFFIC: [(&str, &str, &str, &str); 3] = [
    (
        "traffic_spike",
        "Traffic spike",
        "% more pageviews than the previous window",
        "100",
    ),
    (
        "traffic_drop",
        "Traffic drop",
        "% fewer pageviews than the previous window",
        "50",
    ),
    (
        "new_referrer_spike",
        "Referrer spike",
        "% of traffic from one new referrer",
        "35",
    ),
];

/// Families on the "New alert" card: `(key, tab label, description)`.
const FAMILIES: [(&str, &str, &str); 4] = [
    (
        "metric",
        "Metric",
        "Fires when a metric's value over the window crosses the threshold.",
    ),
    (
        "events",
        "Event count",
        "Fires when the number of events in the window crosses the threshold.",
    ),
    (
        "sql",
        "SQL",
        "Fires when the first value your query returns crosses the threshold.",
    ),
    (
        "traffic",
        "Web traffic",
        "Compares each window of pageviews with the one before it.",
    ),
];

const AGGS: [&str; 5] = ["avg", "max", "min", "sum", "count"];

fn label_for(kind: &str) -> &'static str {
    match kind {
        "metric_threshold" => "Metric",
        "event_count" => "Event count",
        "sql_value" => "SQL value",
        k => TRAFFIC.iter().find(|x| x.0 == k).map_or("Alert", |x| x.1),
    }
}

fn family_of(kind: &str) -> &'static str {
    match kind {
        "metric_threshold" => "metric",
        "event_count" => "events",
        "sql_value" => "sql",
        _ => "traffic",
    }
}

#[query_params(error = bad_request)]
struct AlertsQuery {
    new: Option<String>,
}

#[page(with(Tab::Alerts))]
async fn alerts_page(cx: &Cx) -> Result<impl View> {
    let q = query_params::<AlertsQuery>(cx)?;
    let family = match q.new.clone() {
        Some(f) => f,
        // Websites mostly want traffic alerts; other sources have metrics.
        None => {
            let source = data::source(cx, *source_id(cx)?).await?;
            if source.kind == SourceKind::Web {
                "traffic"
            } else {
                "metric"
            }
            .into()
        }
    };
    render(cx, None, family).await
}

#[derive(Deserialize)]
struct AlertForm {
    intent: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    threshold: String,
    #[serde(default)]
    window: String,
    #[serde(default)]
    enabled: String,
    #[serde(default)]
    op: String,
    #[serde(default)]
    metric: String,
    #[serde(default)]
    agg: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    event: String,
    #[serde(default)]
    sql: String,
}

/// `host=web-1, region=eu` → tag filters. Pairs without `=` are an error.
fn parse_tags(s: &str) -> std::result::Result<Vec<TagFilterBody>, String> {
    s.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) if !k.trim().is_empty() => Ok(TagFilterBody {
                key: k.trim().to_string(),
                value: v.trim().to_string(),
            }),
            _ => Err(format!("Tag filter \"{p}\" should look like key=value.")),
        })
        .collect()
}

fn non_empty(s: &str) -> Option<String> {
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}

fn create_body(form: &AlertForm) -> std::result::Result<CreateAlertBody, String> {
    let threshold = form
        .threshold
        .trim()
        .parse::<f64>()
        .map_err(|_| "Threshold must be a number.".to_string())?;
    let window_minutes = if form.window.trim().is_empty() {
        0
    } else {
        form.window
            .trim()
            .parse::<u32>()
            .map_err(|_| "Window must be a whole number of minutes.".to_string())?
    };
    let mut body = CreateAlertBody {
        alert_type: form.kind.clone(),
        threshold,
        window_minutes,
        op: non_empty(&form.op),
        ..Default::default()
    };
    match form.kind.as_str() {
        "metric_threshold" => {
            body.metric = non_empty(&form.metric);
            body.agg = non_empty(&form.agg);
            body.tags = parse_tags(&form.tags)?;
        }
        "event_count" => body.event = non_empty(&form.event),
        "sql_value" => body.sql = non_empty(&form.sql),
        _ => body.op = None,
    }
    Ok(body)
}

#[page(POST, with(Tab::Alerts))]
async fn change_alert(cx: &Cx, Form(form): Form<AlertForm>) -> Result<impl View> {
    let site = *source_id(cx)?;
    let base = format!("/api/v1/sites/{site}/analytics-alerts");
    let outcome: std::result::Result<serde_json::Value, String> = match form.intent.as_str() {
        "create" => match create_body(&form) {
            Ok(body) => api::send(cx, Method::POST, &base, &body).await?,
            Err(e) => Err(e),
        },
        "toggle" => {
            let body = json!({ "enabled": form.enabled == "true" });
            api::send(cx, Method::PATCH, &format!("{base}/{}", form.id), &body).await?
        }
        "delete" => api::send_empty(cx, Method::DELETE, &format!("{base}/{}", form.id)).await?,
        _ => Err("Unknown action.".into()),
    };
    let family = family_of(&form.kind).to_string();
    match outcome {
        Ok(_) if form.intent == "create" => {
            Err(see_other(format!("{}?new={family}", url(site, "/alerts"))).into())
        }
        Ok(_) => Err(see_other(url(site, "/alerts")).into()),
        Err(problem) => render(cx, Some(problem), family).await,
    }
}

async fn render<'a>(
    cx: &'a Cx,
    problem: Option<String>,
    family: String,
) -> Result<impl View + use<'a>> {
    let id = *source_id(cx)?;
    let alerts: AlertsList = api::get(cx, &format!("/api/v1/sites/{id}/analytics-alerts")).await?;
    let channels: ChannelsList =
        api::get(cx, &format!("/api/v1/sites/{id}/alert-channels")).await?;
    let has_channels = !channels.channels.is_empty();
    let family = FAMILIES
        .iter()
        .find(|f| f.0 == family)
        .copied()
        .unwrap_or(FAMILIES[0]);
    // Metric names seen in the last week, for the metric picker.
    let metrics = if family.0 == "metric" {
        let end = Utc::now();
        let range = TimeRange {
            start: end - Duration::days(7),
            end,
        };
        data::state(cx)
            .backend
            .list_metrics(id, &range)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let new_url = move |key: &str| format!("{}?new={key}", url(id, "/alerts"));
    Ok(view! {
        if !has_channels {
            <div role="note" class="mb-6 rounded-xl border border-border p-4 text-sm">
                <p class="font-medium">"No notification destinations yet"</p>
                <p class="mt-1 text-muted-foreground">
                    "Alerts are checked every minute, but nothing is sent until you add a Slack, Telegram or webhook destination under "
                    <a class="underline" href=(url(id, "/settings"))>"Settings"</a>
                    "."
                </p>
            </div>
        }
        if let Some(p) = &problem {
            <p role="alert" class="mb-4 text-sm text-destructive">(p)</p>
        }
        <div class="grid gap-6 lg:grid-cols-[1fr_24rem]">
            <section aria-labelledby="alerts-heading">
                <h2 id="alerts-heading" class="mb-3 text-sm font-semibold">"Alerts"</h2>
                if alerts.alerts.is_empty() {
                    <p class="text-sm text-muted-foreground">
                        "None yet. Add one with the form: a metric crossing a threshold, too many or too few events, or any SQL value."
                    </p>
                } else {
                    <ul class="divide-y divide-border rounded-xl border border-border">
                        for a in &alerts.alerts {
                            <li class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                                <div class="min-w-0">
                                    <p class="text-sm font-medium">
                                        (label_for(&a.kind))
                                        if !a.enabled {
                                            <span class="ml-2 text-xs text-muted-foreground uppercase">"Off"</span>
                                        }
                                    </p>
                                    <p class="text-sm break-words text-muted-foreground">
                                        if a.summary.is_empty() {
                                            (a.config.threshold) " threshold, "
                                            (a.config.window_minutes) "-minute window"
                                        } else {
                                            (&a.summary)
                                        }
                                    </p>
                                    <p class="text-xs text-muted-foreground">
                                        match a.last_fired_at {
                                            Some(t) => { "Last fired " (data::ago(t)) }
                                            None => { "Never fired" }
                                        }
                                    </p>
                                </div>
                                <div class="flex gap-2">
                                    <form method="post">
                                        <input type="hidden" name="intent" value="toggle">
                                        <input type="hidden" name="id" value=(&a.id)>
                                        <input type="hidden" name="kind" value=(&a.kind)>
                                        <input
                                            type="hidden"
                                            name="enabled"
                                            value=(if a.enabled { "false" } else { "true" })
                                        >
                                        button(
                                            variant: ButtonVariant::Outline,
                                            size: ButtonSize::Sm,
                                            attrs: attributes! {
                                                type="submit"
                                                aria-label=(format!(
                                                    "{} {}",
                                                    if a.enabled { "Turn off" } else { "Turn on" },
                                                    label_for(&a.kind)
                                                ))
                                            },
                                            (if a.enabled { "Turn off" } else { "Turn on" })
                                        )
                                    </form>
                                    <form method="post">
                                        <input type="hidden" name="intent" value="delete">
                                        <input type="hidden" name="id" value=(&a.id)>
                                        <input type="hidden" name="kind" value=(&a.kind)>
                                        button(
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::Sm,
                                            attrs: attributes! {
                                                type="submit"
                                                aria-label=(format!("Delete {}", label_for(&a.kind)))
                                            },
                                            "Delete"
                                        )
                                    </form>
                                </div>
                            </li>
                        }
                    </ul>
                }
            </section>
            card(
                card_header(
                    card_title("New alert")
                    <nav aria-label="Alert type" class="flex flex-wrap gap-1">
                        for (key, name, _) in FAMILIES {
                            <a
                                href=(new_url(key))
                                aria-current=(if key == family.0 { Some("page") } else { None })
                                class=(if key == family.0 {
                                    "rounded-md bg-muted px-2.5 py-1 text-sm font-medium"
                                } else {
                                    "rounded-md px-2.5 py-1 text-sm text-muted-foreground hover:text-foreground"
                                })
                            >
                                (name)
                            </a>
                        }
                    </nav>
                    card_description((family.2))
                )
                card_content(
                    <form method="post" class="grid gap-3">
                        <input type="hidden" name="intent" value="create">
                        if family.0 == "traffic" {
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-kind" }, "Type")
                                <select id="alert-kind" name="kind" class=(SELECT)>
                                    for (k, l, what, _) in TRAFFIC {
                                        <option value=(k)>(l) " (" (what) ")"</option>
                                    }
                                </select>
                            </div>
                        } else if family.0 == "metric" {
                            <input type="hidden" name="kind" value="metric_threshold">
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-metric" }, "Metric")
                                input(
                                    attrs: attributes! {
                                        id="alert-metric" name="metric" required=(true)
                                        list="alert-metric-names" autocomplete="off"
                                        placeholder="cpu.usage" class="font-mono"
                                    }
                                )
                                <datalist id="alert-metric-names">
                                    for m in &metrics {
                                        <option value=(&m.name)></option>
                                    }
                                </datalist>
                            </div>
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-agg" }, "Aggregate")
                                <select id="alert-agg" name="agg" class=(SELECT)>
                                    for a in AGGS {
                                        <option value=(a)>(a)</option>
                                    }
                                </select>
                            </div>
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-tags" }, "Only tags (optional)")
                                input(
                                    attrs: attributes! {
                                        id="alert-tags" name="tags" autocomplete="off"
                                        placeholder="host=web-1, region=eu" class="font-mono"
                                    }
                                )
                            </div>
                        } else if family.0 == "events" {
                            <input type="hidden" name="kind" value="event_count">
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-event" }, "Event name (optional)")
                                input(
                                    attrs: attributes! {
                                        id="alert-event" name="event" autocomplete="off"
                                        placeholder="All events" class="font-mono"
                                    }
                                )
                            </div>
                        } else {
                            <input type="hidden" name="kind" value="sql_value">
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-sql" }, "Query")
                                textarea(
                                    attrs: attributes! {
                                        id="alert-sql" name="sql" rows="5" required=(true)
                                        spellcheck="false" class="font-mono text-sm"
                                        aria-describedby="alert-sql-hint"
                                    },
                                    "SELECT count(*) FROM events\nWHERE name = 'error'\n  AND timestamp > now() - INTERVAL '15 minutes'"
                                )
                                <p id="alert-sql-hint" class="text-xs text-muted-foreground">
                                    "The first column of the first row is compared. Set the time range in the query."
                                </p>
                            </div>
                        }
                        if family.0 != "traffic" {
                            <div class="grid grid-cols-[auto_1fr] gap-2">
                                <div class="grid gap-2">
                                    label(attrs: attributes! { for="alert-op" }, "Fires when")
                                    <select id="alert-op" name="op" class=(SELECT)>
                                        <option value="above">"above"</option>
                                        <option value="below">"below"</option>
                                    </select>
                                </div>
                                <div class="grid gap-2">
                                    label(attrs: attributes! { for="alert-threshold" }, "Threshold")
                                    input(
                                        attrs: attributes! {
                                            id="alert-threshold" name="threshold" type="number"
                                            step="any" required=(true)
                                            value=(if family.0 == "metric" { "90" } else { "0" })
                                        }
                                    )
                                </div>
                            </div>
                        } else {
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-threshold" }, "Threshold (%)")
                                input(
                                    attrs: attributes! {
                                        id="alert-threshold" name="threshold" type="number"
                                        min="1" step="any" required=(true) value=(TRAFFIC[0].3)
                                    }
                                )
                            </div>
                        }
                        if family.0 != "sql" {
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="alert-window" }, "Window (minutes)")
                                input(
                                    attrs: attributes! {
                                        id="alert-window" name="window" type="number"
                                        min="1" required=(true)
                                        value=(if family.0 == "traffic" { "60" } else { "5" })
                                    }
                                )
                            </div>
                        }
                        <div>
                            button(attrs: attributes! { type="submit" }, "Add alert")
                        </div>
                    </form>
                )
            )
        </div>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tag_filters() {
        assert_eq!(parse_tags("").unwrap(), vec![]);
        let t = parse_tags(" host=a , region = eu").unwrap();
        assert_eq!(t[0].key, "host");
        assert_eq!(t[1].value, "eu");
        assert!(parse_tags("host").is_err());
        assert!(parse_tags("=a").is_err());
    }
}
