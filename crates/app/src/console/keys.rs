//! `/keys`: API keys of the whole organization, and the owner's password.
//!
//! Keys bound to one source are also on that source's Keys tab; this page
//! lists every key and creates read keys that work for all sources.

use std::collections::HashMap;

use http::Method;
use serde::Deserialize;
use serde_json::json;
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page},
    view::{View, attributes, view},
};

use crate::{
    api::{
        self,
        types::{CreateKeyBody, CreatedApiKey, KeysList},
    },
    components::{
        button::{ButtonSize, ButtonVariant, button},
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
        table::{table, table_body, table_cell, table_head, table_header, table_row},
    },
    data,
};

#[page]
async fn keys_page(cx: &Cx) -> Result<impl View> {
    render(cx, Outcome::default()).await
}

#[derive(Default)]
struct Outcome {
    created: Option<CreatedApiKey>,
    key_problem: Option<String>,
    password: Option<std::result::Result<String, String>>,
}

#[derive(Deserialize)]
struct KeysForm {
    intent: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    current: String,
    #[serde(default)]
    new: String,
    #[serde(default)]
    confirm: String,
}

#[page(POST)]
async fn change_keys(cx: &Cx, Form(form): Form<KeysForm>) -> Result<impl View> {
    let mut out = Outcome::default();
    match form.intent.as_str() {
        "create" => {
            let body = CreateKeyBody {
                name: form.name.trim().to_string(),
                scope: "read".into(),
                site_id: None,
            };
            match api::send(cx, Method::POST, "/api/v1/keys", &body).await? {
                Ok(created) => out.created = Some(created),
                Err(e) => out.key_problem = Some(e),
            }
        }
        "revoke" => {
            let r: std::result::Result<serde_json::Value, String> =
                api::send_empty(cx, Method::DELETE, &format!("/api/v1/keys/{}", form.id)).await?;
            match r {
                Ok(_) => return Err(see_other("/keys").into()),
                Err(e) => out.key_problem = Some(e),
            }
        }
        "password" => {
            out.password = Some(if form.new != form.confirm {
                Err("The new password and its confirmation differ.".into())
            } else {
                let body = json!({ "current_password": form.current, "new_password": form.new });
                let r: std::result::Result<serde_json::Value, String> =
                    api::send(cx, Method::POST, "/api/v1/me/password", &body).await?;
                r.map(|_| "Password changed. Other sessions are signed out.".to_string())
            });
        }
        _ => out.key_problem = Some("Unknown action.".into()),
    }
    render(cx, out).await
}

async fn render<'a>(cx: &'a Cx, out: Outcome) -> Result<impl View + use<'a>> {
    let keys: KeysList = api::get(cx, "/api/v1/keys").await?;
    let names: HashMap<String, String> = data::sources(cx)
        .await?
        .into_iter()
        .map(|s| (s.id.to_string(), s.name))
        .collect();
    Ok(view! {
        <h1 class="mb-6 text-2xl font-semibold tracking-tight">"API keys"</h1>
        if let Some(c) = &out.created {
            <div role="status" class="mb-6 rounded-xl border border-border p-4">
                <p class="font-medium">
                    "Key “"(&c.name)"” created. Copy it now; it won't be shown again."
                </p>
                <pre class="mt-3 overflow-x-auto rounded-md bg-muted p-3 font-mono text-sm"><code>(&c.secret)</code></pre>
            </div>
        }
        if let Some(p) = &out.key_problem {
            <p role="alert" class="mb-4 text-sm text-destructive">(p)</p>
        }
        if keys.keys.is_empty() {
            <p class="text-sm text-muted-foreground">"No keys yet."</p>
        } else {
            <div class="overflow-x-auto rounded-md border border-border">
                table(
                    table_header(
                        table_row(
                            table_head("Name")
                            table_head("Scope")
                            table_head("Source")
                            table_head("Key")
                            table_head("Last used")
                            table_head(<span class="sr-only">"Actions"</span>)
                        )
                    )
                    table_body(
                        for k in &keys.keys {
                            table_row(
                                table_cell((&k.name))
                                table_cell((&k.scope))
                                table_cell(
                                    match &k.site_id {
                                        Some(sid) => {
                                            <a
                                                class="underline-offset-4 hover:underline"
                                                href=(format!("/sites/{sid}/keys"))
                                            >
                                                (names.get(sid).cloned().unwrap_or_else(|| sid.clone()))
                                            </a>
                                        }
                                        None => {
                                            <span class="text-muted-foreground">"All sources"</span>
                                        }
                                    }
                                )
                                table_cell(
                                    attrs: attributes! { class="font-mono" },
                                    (&k.display_prefix)"…"
                                )
                                table_cell((k.last_used_at.clone().map(|t| t.chars().take(10).collect::<String>()).unwrap_or_else(|| "never".into())))
                                table_cell(
                                    <form method="post">
                                        <input type="hidden" name="intent" value="revoke">
                                        <input type="hidden" name="id" value=(&k.id)>
                                        button(
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::Sm,
                                            attrs: attributes! {
                                                type="submit"
                                                aria-label=(format!("Revoke {}", k.name))
                                            },
                                            "Revoke"
                                        )
                                    </form>
                                )
                            )
                        }
                    )
                )
            </div>
        }
        <div class="mt-8 grid gap-6 md:grid-cols-2">
            card(
                card_header(
                    card_title("New read key")
                    card_description(
                        "Reads every source: for the CLI, scripts and dashboards elsewhere. For a key limited to one source, or an ingest key, use that source's Keys tab."
                    )
                )
                card_content(
                    <form method="post" class="grid gap-3">
                        <input type="hidden" name="intent" value="create">
                        label(attrs: attributes! { for="key-name" }, "Name")
                        input(attrs: attributes! { id="key-name" name="name" required=(true) maxlength="100" placeholder="laptop-cli" })
                        <div>button(attrs: attributes! { type="submit" }, "Create key")</div>
                    </form>
                )
            )
            card(
                card_header(
                    card_title("Password")
                    card_description("At least 12 characters. Changing it signs out every other session.")
                )
                card_content(
                    <form method="post" class="grid gap-3">
                        <input type="hidden" name="intent" value="password">
                        match &out.password {
                            Some(Ok(msg)) => {
                                <p role="status" class="text-sm text-muted-foreground">(msg)</p>
                            }
                            Some(Err(msg)) => {
                                <p role="alert" class="text-sm text-destructive">(msg)</p>
                            }
                            None => {

                            }
                        }
                        label(attrs: attributes! { for="pw-current" }, "Current password")
                        input(attrs: attributes! { id="pw-current" name="current" type="password" required=(true) autocomplete="current-password" })
                        label(attrs: attributes! { for="pw-new" }, "New password")
                        input(attrs: attributes! { id="pw-new" name="new" type="password" required=(true) minlength="12" autocomplete="new-password" })
                        label(attrs: attributes! { for="pw-confirm" }, "Confirm new password")
                        input(attrs: attributes! { id="pw-confirm" name="confirm" type="password" required=(true) minlength="12" autocomplete="new-password" })
                        <div>button(attrs: attributes! { type="submit" }, "Change password")</div>
                    </form>
                )
            )
        </div>
    })
}
