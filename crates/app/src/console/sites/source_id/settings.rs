//! `/sites/{source_id}/settings`: name and domain, the analytics digest,
//! notification destinations, and deactivation.

use http::Method;
use serde::Deserialize;
use serde_json::json;
use stomatopod_core::domain::site::SourceKind;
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
        types::{ChannelTestResult, ChannelsList, DigestSubscriptionResponse},
    },
    components::{
        button::{ButtonSize, ButtonVariant, button},
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
    },
    data,
};

/// Destination kinds: `(value, label, address label, address placeholder, secret label)`.
const CHANNELS: [(&str, &str, &str, &str, &str); 3] = [
    (
        "slack",
        "Slack",
        "Incoming webhook URL",
        "https://hooks.slack.com/services/…",
        "Signing secret (optional)",
    ),
    (
        "telegram",
        "Telegram",
        "Chat ID",
        "-1001234567890",
        "Bot token",
    ),
    (
        "webhook",
        "Webhook",
        "URL",
        "https://example.com/hooks/stomatopod",
        "Signing secret (optional)",
    ),
];

#[query_params(error = bad_request)]
struct SettingsQuery {
    /// Set after the general form saved.
    saved: Option<String>,
}

#[page(with(Tab::Settings))]
async fn settings_page(cx: &Cx) -> Result<impl View> {
    let q = query_params::<SettingsQuery>(cx)?;
    let notice = if q.saved.is_some() {
        Notice::General(Ok("Saved.".into()))
    } else {
        Notice::None
    };
    render(cx, notice).await
}

/// What the last POST has to say, shown beside the form it came from.
enum Notice {
    None,
    General(Result2),
    Digest(Result2),
    Channels(Result2),
}

/// `Ok(message)` or `Err(problem)`.
type Result2 = std::result::Result<String, String>;

#[derive(Deserialize)]
struct SettingsForm {
    intent: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    frequency: String,
    #[serde(default)]
    enabled: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    id: String,
}

#[page(POST, with(Tab::Settings))]
async fn change_settings(cx: &Cx, Form(form): Form<SettingsForm>) -> Result<impl View> {
    let id = *source_id(cx)?;
    let site = format!("/api/v1/sites/{id}");
    let notice = match form.intent.as_str() {
        "general" => {
            let body = json!({ "name": form.name.trim(), "domain": form.domain.trim() });
            let r: std::result::Result<serde_json::Value, String> =
                api::send(cx, Method::PATCH, &site, &body).await?;
            match r {
                // Redirect so the page header, rendered before the save, shows the new name.
                Ok(_) => return Err(see_other(format!("{}?saved=1", url(id, "/settings"))).into()),
                Err(e) => Notice::General(Err(e)),
            }
        }
        "digest" => {
            let body = json!({ "frequency": form.frequency, "enabled": form.enabled.is_some() });
            let r: std::result::Result<serde_json::Value, String> = api::send(
                cx,
                Method::PUT,
                &format!("{site}/digest-subscription"),
                &body,
            )
            .await?;
            Notice::Digest(r.map(|_| "Saved.".to_string()))
        }
        "digest-test" => {
            let r: std::result::Result<serde_json::Value, String> = api::send_empty(
                cx,
                Method::POST,
                &format!("{site}/digest-subscription/test"),
            )
            .await?;
            Notice::Digest(r.map(|_| "Test digest sent.".to_string()))
        }
        "channel-add" => {
            let secret = form.secret.trim();
            let body = json!({
                "kind": form.kind,
                "url": form.address.trim(),
                "secret": (!secret.is_empty()).then_some(secret),
            });
            let r: std::result::Result<serde_json::Value, String> =
                api::send(cx, Method::POST, &format!("{site}/alert-channels"), &body).await?;
            Notice::Channels(r.map(|_| "Destination added.".to_string()))
        }
        "channel-test" => {
            let r: std::result::Result<ChannelTestResult, String> = api::send_empty(
                cx,
                Method::POST,
                &format!("{site}/alert-channels/{}/test", form.id),
            )
            .await?;
            Notice::Channels(match r {
                Ok(t) if t.result == "ok" => Ok("Test message delivered.".into()),
                Ok(t) => Err(format!("Test failed: {}", t.error.unwrap_or_default())),
                Err(e) => Err(e),
            })
        }
        "channel-delete" => {
            let r: std::result::Result<serde_json::Value, String> = api::send_empty(
                cx,
                Method::DELETE,
                &format!("{site}/alert-channels/{}", form.id),
            )
            .await?;
            Notice::Channels(r.map(|_| "Destination removed.".to_string()))
        }
        "deactivate" => {
            let r: std::result::Result<serde_json::Value, String> =
                api::send(cx, Method::PATCH, &site, &json!({ "is_active": false })).await?;
            match r {
                Ok(_) => return Err(see_other("/").into()),
                Err(e) => Notice::General(Err(e)),
            }
        }
        _ => Notice::General(Err("Unknown action.".into())),
    };
    render(cx, notice).await
}

#[topcoat::view::component]
async fn notice(cx: &Cx, n: Option<Result2>) -> Result<impl View> {
    Ok(view! {
        match &n {
            Some(Ok(msg)) => {
                <p role="status" class="text-sm text-muted-foreground">(msg)</p>
            }
            Some(Err(msg)) => {
                <p role="alert" class="text-sm text-destructive">(msg)</p>
            }
            None => {

            }
        }
    })
}

async fn render<'a>(cx: &'a Cx, n: Notice) -> Result<impl View + use<'a>> {
    let id = *source_id(cx)?;
    // Fresh, not memoized: a save in this request changed it.
    let site = data::state(cx)
        .meta
        .get_site(id)
        .await?
        .ok_or_else(topcoat::router::error::not_found)?;
    let web = site.kind == SourceKind::Web;
    let (general, digest_n, channels_n) = match n {
        Notice::None => (None, None, None),
        Notice::General(r) => (Some(r), None, None),
        Notice::Digest(r) => (None, Some(r), None),
        Notice::Channels(r) => (None, None, Some(r)),
    };
    let (digest, channels) = if web {
        let d: DigestSubscriptionResponse =
            api::get(cx, &format!("/api/v1/sites/{id}/digest-subscription")).await?;
        let c: ChannelsList = api::get(cx, &format!("/api/v1/sites/{id}/alert-channels")).await?;
        (d.subscription, c.channels)
    } else {
        (None, Vec::new())
    };
    let frequency = digest
        .as_ref()
        .map_or("weekly".to_string(), |d| d.frequency.clone());
    let digest_on = digest.as_ref().is_some_and(|d| d.enabled);
    let has_digest = digest.is_some();
    Ok(view! {
        <div class="grid max-w-3xl gap-6">
            card(
                card_header(card_title("General"))
                card_content(
                    <form method="post" class="grid gap-4">
                        <input type="hidden" name="intent" value="general">
                        <div class="grid gap-4 sm:grid-cols-2">
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="site-name" }, "Name")
                                input(
                                    attrs: attributes! {
                                        id="site-name" name="name" required=(true)
                                        maxlength="100" value=(&site.name)
                                    }
                                )
                            </div>
                            <div class="grid gap-2">
                                label(attrs: attributes! { for="site-domain" }, "Domain")
                                input(
                                    attrs: attributes! {
                                        id="site-domain" name="domain" value=(&site.domain)
                                        placeholder="example.com"
                                    }
                                )
                            </div>
                        </div>
                        <div class="flex items-center gap-3">
                            button(attrs: attributes! { type="submit" }, "Save")
                            notice(n: general)
                        </div>
                    </form>
                )
            )
            if web {
                card(
                    card_header(
                        card_title("Analytics digest")
                        card_description(
                            "A weekly or monthly summary, sent to the notification destinations below."
                        )
                    )
                    card_content(
                        <form method="post" class="flex flex-wrap items-center gap-4">
                            <label class="inline-flex items-center gap-2 text-sm">
                                <input
                                    type="checkbox"
                                    name="enabled"
                                    value="1"
                                    checked=(digest_on)
                                    class="size-4"
                                >
                                "Send a digest"
                            </label>
                            <label class="inline-flex items-center gap-2 text-sm">
                                <span class="sr-only">"Frequency"</span>
                                <select name="frequency" class=(SELECT)>
                                    for (v, t) in [("weekly", "Weekly"), ("monthly", "Monthly"), ("both", "Weekly and monthly")] {
                                        <option value=(v) selected=(v == frequency)>(t)</option>
                                    }
                                </select>
                            </label>
                            button(
                                attrs: attributes! { type="submit" name="intent" value="digest" },
                                "Save"
                            )
                            if has_digest {
                                button(
                                    variant: ButtonVariant::Outline,
                                    attrs: attributes! {
                                        type="submit" name="intent" value="digest-test"
                                    },
                                    "Send a test"
                                )
                            }
                            notice(n: digest_n)
                        </form>
                    )
                )
                card(
                    card_header(
                        card_title("Notification destinations")
                        card_description("Where alerts and digests are delivered.")
                    )
                    card_content(
                        <div class="grid gap-6">
                            notice(n: channels_n)
                            if channels.is_empty() {
                                <p class="text-sm text-muted-foreground">"None yet."</p>
                            } else {
                                <ul class="divide-y divide-border rounded-md border border-border">
                                    for c in &channels {
                                        <li class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                                            <div class="min-w-0">
                                                <p class="text-sm">
                                                    <span class="font-medium capitalize">(&c.kind)</span>
                                                    " "
                                                    <span class="font-mono break-all text-muted-foreground">(&c.url)</span>
                                                </p>
                                                if c.last_error_at.is_some() {
                                                    <p class="text-sm text-destructive">"The last delivery failed."</p>
                                                }
                                            </div>
                                            <form method="post" class="flex gap-2">
                                                <input type="hidden" name="id" value=(&c.id)>
                                                button(
                                                    variant: ButtonVariant::Outline,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! {
                                                        type="submit" name="intent" value="channel-test"
                                                        aria-label=(format!("Send a test to {}", c.url))
                                                    },
                                                    "Test"
                                                )
                                                button(
                                                    variant: ButtonVariant::Ghost,
                                                    size: ButtonSize::Sm,
                                                    attrs: attributes! {
                                                        type="submit" name="intent" value="channel-delete"
                                                        aria-label=(format!("Remove {}", c.url))
                                                    },
                                                    "Remove"
                                                )
                                            </form>
                                        </li>
                                    }
                                </ul>
                            }
                            <form method="post" class="grid gap-3" autocomplete="off">
                                <input type="hidden" name="intent" value="channel-add">
                                <h3 class="text-sm font-semibold">"Add a destination"</h3>
                                <div class="grid gap-2">
                                    label(attrs: attributes! { for="channel-kind" }, "Kind")
                                    <select id="channel-kind" name="kind" class=(SELECT)>
                                        for (v, t, ..) in CHANNELS {
                                            <option value=(v)>(t)</option>
                                        }
                                    </select>
                                </div>
                                <div class="grid gap-2">
                                    label(attrs: attributes! { for="channel-address" }, "URL, or chat ID for Telegram")
                                    input(
                                        attrs: attributes! {
                                            id="channel-address" name="address" required=(true)
                                            placeholder=(CHANNELS[0].3)
                                            aria-describedby="channel-hint"
                                        }
                                    )
                                </div>
                                <div class="grid gap-2">
                                    label(attrs: attributes! { for="channel-secret" }, "Secret: bot token for Telegram, optional signing secret otherwise")
                                    input(
                                        attrs: attributes! {
                                            id="channel-secret" name="secret" type="password"
                                            autocomplete="off" data-1p-ignore="true" data-lpignore="true"
                                        }
                                    )
                                </div>
                                <p id="channel-hint" class="text-sm text-muted-foreground">
                                    "Slack: an incoming webhook URL. Telegram: create a bot with @BotFather, then give the chat ID and the bot token. Webhook: any public URL; payloads are signed when you set a secret."
                                </p>
                                <div>
                                    button(attrs: attributes! { type="submit" }, "Add destination")
                                </div>
                            </form>
                        </div>
                    )
                )
            }
            card(
                attrs: attributes! { class="border-destructive/40" },
                card_header(
                    card_title("Deactivate")
                    card_description(
                        "A deactivated source stops accepting data and leaves the sources list. Its data is kept."
                    )
                )
                card_content(
                    <form method="post">
                        <input type="hidden" name="intent" value="deactivate">
                        button(
                            variant: ButtonVariant::Destructive,
                            attrs: attributes! { type="submit" },
                            "Deactivate source"
                        )
                    </form>
                )
            )
        </div>
    })
}
