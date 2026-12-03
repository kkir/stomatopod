//! `/console/{source_id}/keys`: API keys bound to this source.
//!
//! Ingest keys send events and metrics; read keys run queries from the CLI or
//! scripts. A new key's secret is shown once, in the response to the POST
//! that created it, and is never stored.

use serde::Deserialize;
use stomatopod_core::domain::api_key::{ApiKey, ApiKeyScope};
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page},
    view::{View, attributes, view},
};
use ulid::Ulid;

use super::{Tab, source_id, url};
use crate::{
    components::{
        button::{ButtonSize, ButtonVariant, button},
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
        table::{table, table_body, table_cell, table_head, table_header, table_row},
    },
    data,
};

#[page(with(Tab::Keys))]
async fn keys_page(cx: &Cx) -> Result<impl View> {
    render(cx, None, None).await
}

#[derive(Deserialize)]
struct KeyForm {
    intent: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    id: String,
}

#[page(POST, with(Tab::Keys))]
async fn change_key(cx: &Cx, Form(form): Form<KeyForm>) -> Result<impl View> {
    let source = *source_id(cx)?;
    let st = data::state(cx);
    match form.intent.as_str() {
        "create" => {
            let name = form.name.trim();
            let problem = if name.is_empty() || name.len() > 100 {
                Some("Name the key (at most 100 characters).")
            } else {
                None
            };
            let scope = ApiKeyScope::parse(&form.scope);
            match (problem, scope) {
                (None, Some(scope)) => {
                    let org = data::org_id(cx).await?;
                    let (key, secret) = match scope {
                        ApiKeyScope::Ingest => ApiKey::new_ingest(org, source, name.into()),
                        ApiKeyScope::Read => ApiKey::new_read(org, Some(source), name.into()),
                    };
                    st.meta.create_api_key(&key).await?;
                    render(cx, Some((key.name, secret)), None).await
                }
                (problem, _) => render(cx, None, Some(problem.unwrap_or("Choose a scope."))).await,
            }
        }
        "revoke" => {
            // Only keys of this source can be revoked from its page.
            let id = Ulid::from_string(&form.id).ok();
            let org = data::org_id(cx).await?;
            let owned = st
                .meta
                .list_api_keys(org)
                .await?
                .into_iter()
                .any(|k| Some(k.id) == id && k.site_id == Some(source));
            if let (true, Some(id)) = (owned, id) {
                st.meta.delete_api_key(id).await?;
                // Cached lookups would keep the key working until restart.
                st.api_key_cache.retain(|_, v| v.key_id != id);
            }
            Err(see_other(url(source, "/keys")).into())
        }
        _ => Err(see_other(url(source, "/keys")).into()),
    }
}

/// The page. `created` is a key made by this request, with its secret.
async fn render<'a>(
    cx: &'a Cx,
    created: Option<(String, String)>,
    problem: Option<&'static str>,
) -> Result<impl View + use<'a>> {
    let source = *source_id(cx)?;
    let org = data::org_id(cx).await?;
    let mut keys: Vec<ApiKey> = data::state(cx)
        .meta
        .list_api_keys(org)
        .await?
        .into_iter()
        .filter(|k| k.site_id == Some(source))
        .collect();
    keys.sort_by_key(|k| std::cmp::Reverse(k.created_at));
    Ok(view! {
        if let Some((name, secret)) = &created {
            <div role="status" class="mb-6 rounded-xl border border-border p-4">
                <p class="font-medium">
                    "Key “"
                    (name)
                    "” created. Copy it now; it won't be shown again."
                </p>
                <pre
                    class="mt-3 overflow-x-auto rounded-md bg-muted p-3 font-mono text-sm"
                >
                    <code>(secret)</code>
                </pre>
                <p class="mt-3 text-sm text-muted-foreground">
                    "Send it as "
                    <code class="font-mono">"Authorization: Bearer <key>"</code>
                    "."
                </p>
            </div>
        }
        if keys.is_empty() {
            <p class="text-sm text-muted-foreground">"This source has no keys yet."</p>
        } else {
            <div class="overflow-x-auto rounded-md border border-border">
                table(
                    table_header(
                        table_row(
                            table_head("Name")
                            table_head("Scope")
                            table_head("Key")
                            table_head("Created")
                            table_head("Last used")
                            table_head(<span class="sr-only">"Actions"</span>)
                        )
                    )
                    table_body(
                        for k in &keys {
                            table_row(
                                table_cell((&k.name))
                                table_cell((k.scope.as_str()))
                                table_cell(
                                    attrs: attributes! { class="font-mono" },
                                    (&k.display_prefix)
                                    "…"
                                )
                                table_cell((data::ago(k.created_at)))
                                table_cell(
                                    (k
                                        .last_used_at
                                        .map(data::ago)
                                        .unwrap_or_else(|| "never".into()))
                                )
                                table_cell(
                                    attrs: attributes! { class="text-right" },
                                    <form method="post">
                                        <input type="hidden" name="intent" value="revoke">
                                        <input type="hidden" name="id" value=(k.id.to_string())>
                                        button(
                                            variant: ButtonVariant::Ghost,
                                            size: ButtonSize::Sm,
                                            attrs: attributes! { type="submit" aria-label=(format!("Revoke {}", k.name)) },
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
        <div class="mt-8 max-w-xl">
            card(
                card_header(
                    card_title("Create a key")
                    card_description(
                        "Ingest keys can only send data to this source. Read keys can only query it."
                    )
                )
                card_content(
                    <form method="post" class="grid gap-4">
                        if let Some(problem) = problem {
                            <p role="alert" class="text-sm text-destructive">
                                (problem)
                            </p>
                        }
                        <input type="hidden" name="intent" value="create">
                        <div class="grid gap-2">
                            label(attrs: attributes! { for="key-name" }, "Name")
                            input(
                                attrs: attributes! {
                                    id="key-name"
                                    name="name"
                                    required=(true)
                                    maxlength="100"
                                    placeholder="production"
                                }
                            )
                        </div>
                        <fieldset class="grid gap-2">
                            <legend class="mb-1 text-sm font-medium">"Scope"</legend>
                            <label class="flex items-center gap-2 text-sm">
                                <input
                                    type="radio"
                                    name="scope"
                                    value="ingest"
                                    checked=(true)
                                >
                                "Ingest: send events and metrics"
                            </label>
                            <label class="flex items-center gap-2 text-sm">
                                <input type="radio" name="scope" value="read">
                                "Read: run queries"
                            </label>
                        </fieldset>
                        <div>
                            button(attrs: attributes! { type="submit" }, "Create key")
                        </div>
                    </form>
                )
            )
        </div>
    })
}
