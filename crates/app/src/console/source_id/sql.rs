//! `/console/{source_id}/sql`: run read-only SQL and keep named queries.
//!
//! The editor is a plain GET form, so every result has a URL that can be
//! bookmarked or shared. Saving and deleting are POSTs that redirect back.

use chrono::Utc;
use serde::Deserialize;
use stomatopod_core::{
    domain::saved_query::{MAX_SAVED_QUERY_SQL, SavedQuery, validate_saved_query_name},
    error::StoreError,
    query::sql::SqlQueryResult,
};
use topcoat::{
    Result,
    context::Cx,
    router::{content::Form, error::see_other, page, query_params},
    view::{View, attributes, view},
};
use ulid::Ulid;

use super::{Tab, source_id, url};
use crate::{
    components::{
        button::{ButtonSize, ButtonVariant, button},
        input::input,
        label::label,
        table::{table, table_body, table_cell, table_head, table_header, table_row},
        textarea::textarea,
    },
    data,
};

/// Rows shown for one run; the store reports whether there were more.
const ROWS: usize = 500;

const EXAMPLE: &str = "SELECT name, count(*) AS n\nFROM events\nWHERE timestamp >= now() - INTERVAL '7 days'\nGROUP BY name\nORDER BY n DESC";

#[query_params(error = bad_request)]
struct SqlQuery {
    /// SQL to run.
    q: Option<String>,
    /// Load (and run) this saved query.
    saved: Option<String>,
}

#[page(with(Tab::Sql))]
async fn sql_page(cx: &Cx) -> Result<impl View> {
    let params = query_params::<SqlQuery>(cx)?;
    render(cx, params.q.clone(), params.saved.clone(), None).await
}

/// Save or delete a saved query.
#[derive(Deserialize)]
struct SavedForm {
    intent: String,
    name: String,
    #[serde(default)]
    sql: String,
    #[serde(default)]
    description: String,
}

#[page(POST, with(Tab::Sql))]
async fn change_saved(cx: &Cx, Form(form): Form<SavedForm>) -> Result<impl View> {
    let id = *source_id(cx)?;
    let meta = &data::state(cx).meta;
    let name = form.name.trim().to_string();
    let problem = match form.intent.as_str() {
        "delete" => {
            meta.delete_saved_query(id, &name).await?;
            return Err(see_other(url(id, "/sql")).into());
        }
        "save" => match validate(&name, &form.sql) {
            Err(problem) => problem,
            Ok(()) => {
                let now = Utc::now();
                let description = form.description.trim();
                meta.upsert_saved_query(&SavedQuery {
                    id: Ulid::new(),
                    site_id: id,
                    name: name.clone(),
                    sql: form.sql.trim().to_string(),
                    description: (!description.is_empty()).then(|| description.to_string()),
                    created_at: now,
                    updated_at: now,
                })
                .await?;
                return Err(see_other(format!("{}?saved={name}", url(id, "/sql"))).into());
            }
        },
        _ => "Unknown action.".to_string(),
    };
    render(cx, Some(form.sql), None, Some((name, problem))).await
}

fn validate(name: &str, sql: &str) -> std::result::Result<(), String> {
    validate_saved_query_name(name).map_err(|e| format!("Query name: {e}."))?;
    if sql.trim().is_empty() {
        return Err("There is no SQL to save.".into());
    }
    if sql.len() > MAX_SAVED_QUERY_SQL {
        return Err("The SQL is too long to save.".into());
    }
    Ok(())
}

/// The editor, results and saved list. `save_error` re-shows a rejected save.
async fn render<'a>(
    cx: &'a Cx,
    q: Option<String>,
    saved: Option<String>,
    save_error: Option<(String, String)>,
) -> Result<impl View + use<'a>> {
    let id = *source_id(cx)?;
    let st = data::state(cx);
    let list = st.meta.list_saved_queries(id).await?;
    let loaded = match &saved {
        Some(name) => st.meta.get_saved_query(id, name).await?,
        None => None,
    };
    let text = q
        .clone()
        .or_else(|| loaded.as_ref().map(|s| s.sql.clone()))
        .unwrap_or_default();
    // Run on an explicit request only, never on a plain visit.
    let outcome = if text.trim().is_empty() || save_error.is_some() {
        None
    } else {
        Some(match st.backend.run_sql(id, &text, ROWS).await {
            Ok(r) => Ok(r),
            Err(StoreError::Query(msg)) => Err(msg),
            Err(e) => return Err(e.into()),
        })
    };
    let save_name = save_error
        .as_ref()
        .map(|(n, _)| n.clone())
        .or_else(|| loaded.as_ref().map(|s| s.name.clone()))
        .unwrap_or_default();
    let shown = if text.is_empty() {
        EXAMPLE.to_string()
    } else {
        text.clone()
    };
    Ok(view! {
        <div class="grid gap-6 lg:grid-cols-[1fr_16rem]">
            <div class="min-w-0">
                <form method="get" class="grid gap-3">
                    label(attrs: attributes! { for="sql-text" class="sr-only" }, "SQL")
                    textarea(
                        attrs: attributes! {
                            id="sql-text"
                            name="q"
                            rows="8"
                            spellcheck="false"
                            class="font-mono text-sm"
                            aria-describedby="sql-hint"
                        },
                        (&shown)
                    )
                    <div class="flex flex-wrap items-center gap-3">
                        button(attrs: attributes! { type="submit" }, "Run")
                        <p id="sql-hint" class="text-sm text-muted-foreground">
                            "Tables: "
                            <code class="font-mono">"events"</code>
                            " (timestamp, name, kind, properties and web fields) and "
                            <code class="font-mono">"metrics"</code>
                            " (timestamp, name, value, tags). Read-only; at most "
                            (ROWS)
                            " rows are shown."
                        </p>
                    </div>
                </form>
                match &outcome {
                    None => {

                    }
                    Some(Err(msg)) => {
                        <p
                            role="alert"
                            class="mt-6 rounded-md border border-destructive/50 p-3 font-mono text-sm text-destructive"
                        >
                            (msg)
                        </p>
                    }
                    Some(Ok(result)) => {
                        results(result: result.clone())
                    }
                }
            </div>
            <aside aria-labelledby="saved-heading">
                <h2 id="saved-heading" class="mb-3 text-sm font-semibold">
                    "Saved queries"
                </h2>
                if list.is_empty() {
                    <p class="text-sm text-muted-foreground">"None yet."</p>
                } else {
                    <ul class="grid gap-1 text-sm">
                        for s in &list {
                            <li class="flex items-center justify-between gap-2">
                                <a
                                    class="truncate font-mono underline-offset-4 hover:underline aria-[current=true]:font-semibold"
                                    href=(format!("{}?saved={}", url(id, "/sql"), s.name))
                                    title=(s.description.clone())
                                    aria-current=(if Some(&s.name) == saved.as_ref() {
                                        "true"
                                    } else {
                                        "false"
                                    })
                                >
                                    (&s.name)
                                </a>
                                <form method="post">
                                    <input type="hidden" name="intent" value="delete">
                                    <input type="hidden" name="name" value=(&s.name)>
                                    button(
                                        variant: ButtonVariant::Ghost,
                                        size: ButtonSize::Sm,
                                        attrs: attributes! { type="submit" aria-label=(format!("Delete {}", s.name)) },
                                        "Delete"
                                    )
                                </form>
                            </li>
                        }
                    </ul>
                }
                if !text.is_empty() {
                    <form
                        method="post"
                        class="mt-6 grid gap-2 border-t border-border pt-4"
                    >
                        <h3 class="text-sm font-semibold">"Save this query"</h3>
                        if let Some((_, problem)) = &save_error {
                            <p role="alert" class="text-sm text-destructive">
                                (problem)
                            </p>
                        }
                        <input type="hidden" name="intent" value="save">
                        <input type="hidden" name="sql" value=(&text)>
                        label(attrs: attributes! { for="save-name" }, "Name")
                        input(
                            attrs: attributes! {
                                id="save-name"
                                name="name"
                                required=(true)
                                maxlength="100"
                                pattern="[A-Za-z0-9._\\-]+"
                                value=(&save_name)
                                placeholder="daily-signups"
                            }
                        )
                        label(
                            attrs: attributes! { for="save-description" },
                            "Description"
                        )
                        input(
                            attrs: attributes! {
                                id="save-description"
                                name="description"
                                value=(loaded
                                    .as_ref()
                                    .and_then(|s| s.description.clone())
                                    .unwrap_or_default())
                            }
                        )
                        <div>
                            button(
                                variant: ButtonVariant::Secondary,
                                attrs: attributes! { type="submit" },
                                "Save"
                            )
                        </div>
                    </form>
                }
            </aside>
        </div>
    })
}

#[topcoat::view::component]
async fn results(cx: &Cx, result: SqlQueryResult) -> Result<impl View> {
    let summary = format!(
        "{} row{}{} in {} ms",
        result.rows.len(),
        if result.rows.len() == 1 { "" } else { "s" },
        if result.truncated {
            " (more not shown)"
        } else {
            ""
        },
        result.elapsed_ms
    );
    Ok(view! {
        <p class="mt-6 mb-2 text-sm text-muted-foreground" role="status">(&summary)</p>
        <div class="max-h-[32rem] overflow-auto rounded-md border border-border">
            table(
                table_header(
                    table_row(
                        for c in &result.columns {
                            table_head(
                                attrs: attributes! { title=(&c.data_type) },
                                (&c.name)
                            )
                        }
                    )
                )
                table_body(
                    for row in &result.rows {
                        table_row(
                            for c in &result.columns {
                                table_cell(
                                    attrs: attributes! { class="font-mono text-xs" },
                                    (data::cell(row.get(&c.name)))
                                )
                            }
                        )
                    }
                )
            )
        </div>
    })
}
