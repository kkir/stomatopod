//! `/sites/{source_id}/alerts`: traffic alerts, sent to the source's
//! notification destinations (set under Settings).

use http::Method;
use serde::Deserialize;
use serde_json::json;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page},
    view::{View, attributes, view},
};

use super::{Tab, source_id, url};
use crate::{
    analytics::SELECT,
    api::{
        self,
        types::{AlertsList, ChannelsList, CreateAlertBody},
    },
    components::{
        button::{ButtonSize, ButtonVariant, button},
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
    },
};

/// `(kind, label, what the threshold measures, default threshold)`.
const KINDS: [(&str, &str, &str, &str); 3] = [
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

fn kind(k: &str) -> (&'static str, &'static str) {
    KINDS
        .iter()
        .find(|x| x.0 == k)
        .map_or(("Alert", "threshold"), |x| (x.1, x.2))
}

#[page(with(Tab::Alerts))]
async fn alerts_page(cx: &Cx) -> Result<impl View> {
    render(cx, None).await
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
}

#[page(POST, with(Tab::Alerts))]
async fn change_alert(cx: &Cx, Form(form): Form<AlertForm>) -> Result<impl View> {
    let site = *source_id(cx)?;
    let base = format!("/api/v1/sites/{site}/analytics-alerts");
    let outcome: std::result::Result<serde_json::Value, String> = match form.intent.as_str() {
        "create" => {
            let threshold = form.threshold.trim().parse::<f64>();
            let window = form.window.trim().parse::<u32>();
            match (threshold, window) {
                (Ok(threshold), Ok(window_minutes)) => {
                    let body = CreateAlertBody {
                        alert_type: form.kind.clone(),
                        threshold,
                        window_minutes,
                    };
                    api::send(cx, Method::POST, &base, &body).await?
                }
                _ => Err("Threshold and window must be numbers.".into()),
            }
        }
        "toggle" => {
            let body = json!({ "enabled": form.enabled == "true" });
            api::send(cx, Method::PATCH, &format!("{base}/{}", form.id), &body).await?
        }
        "delete" => api::send_empty(cx, Method::DELETE, &format!("{base}/{}", form.id)).await?,
        _ => Err("Unknown action.".into()),
    };
    match outcome {
        Ok(_) => Err(see_other(url(site, "/alerts")).into()),
        Err(problem) => render(cx, Some(problem)).await,
    }
}

async fn render<'a>(cx: &'a Cx, problem: Option<String>) -> Result<impl View + use<'a>> {
    let id = *source_id(cx)?;
    let alerts: AlertsList = api::get(cx, &format!("/api/v1/sites/{id}/analytics-alerts")).await?;
    let channels: ChannelsList =
        api::get(cx, &format!("/api/v1/sites/{id}/alert-channels")).await?;
    let has_channels = !channels.channels.is_empty();
    Ok(view! {
        if !has_channels {
            <div role="note" class="mb-6 rounded-xl border border-border p-4 text-sm">
                <p class="font-medium">"No notification destinations yet"</p>
                <p class="mt-1 text-muted-foreground">
                    "Alerts are checked in the background, but nothing is sent until you add a Slack, Telegram or webhook destination under "
                    <a class="underline" href=(url(id, "/settings"))>"Settings"</a>
                    "."
                </p>
            </div>
        }
        if let Some(p) = &problem {
            <p role="alert" class="mb-4 text-sm text-destructive">(p)</p>
        }
        <div class="grid gap-6 lg:grid-cols-[1fr_20rem]">
            <section aria-labelledby="alerts-heading">
                <h2 id="alerts-heading" class="mb-3 text-sm font-semibold">"Alerts"</h2>
                if alerts.alerts.is_empty() {
                    <p class="text-sm text-muted-foreground">
                        "None. New websites start with spike, drop and referrer alerts; add one with the form."
                    </p>
                } else {
                    <ul class="divide-y divide-border rounded-xl border border-border">
                        for a in &alerts.alerts {
                            <li class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                                <div>
                                    <p class="text-sm font-medium">
                                        (kind(&a.kind).0)
                                        if !a.enabled {
                                            <span class="ml-2 text-xs text-muted-foreground uppercase">"Off"</span>
                                        }
                                    </p>
                                    <p class="text-sm text-muted-foreground">
                                        (a.config.threshold)
                                        (kind(&a.kind).1)
                                        ", "
                                        (a.config.window_minutes)
                                        "-minute window"
                                    </p>
                                </div>
                                <div class="flex gap-2">
                                    <form method="post">
                                        <input type="hidden" name="intent" value="toggle">
                                        <input type="hidden" name="id" value=(&a.id)>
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
                                                    kind(&a.kind).0
                                                ))
                                            },
                                            (if a.enabled { "Turn off" } else { "Turn on" })
                                        )
                                    </form>
                                    <form method="post">
                                        <input type="hidden" name="intent" value="delete">
                                        <input type="hidden" name="id" value=(&a.id)>
                                        button(
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::Sm,
                                            attrs: attributes! {
                                                type="submit"
                                                aria-label=(format!("Delete {}", kind(&a.kind).0))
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
                    card_description("Compares each window with the one before it.")
                )
                card_content(
                    <form method="post" class="grid gap-3">
                        <input type="hidden" name="intent" value="create">
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="alert-kind" }, "Type")
                            <select id="alert-kind" name="kind" class=(SELECT)>
                                for (k, l, _, _) in KINDS {
                                    <option value=(k)>(l)</option>
                                }
                            </select>
                        </div>
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="alert-threshold" }, "Threshold (%)")
                            input(
                                attrs: attributes! {
                                    id="alert-threshold" name="threshold" type="number"
                                    min="1" step="any" required=(true) value=(KINDS[0].3)
                                }
                            )
                        </div>
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="alert-window" }, "Window (minutes)")
                            input(
                                attrs: attributes! {
                                    id="alert-window" name="window" type="number"
                                    min="5" required=(true) value="60"
                                }
                            )
                        </div>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Add alert")
                        </div>
                    </form>
                )
            )
        </div>
    })
}
