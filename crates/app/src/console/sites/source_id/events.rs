//! `/sites/{source_id}/events`: the most recent events, optionally of one name.

use topcoat::{
    Result,
    context::Cx,
    router::{page, query_params},
    view::{View, attributes, view},
};

use super::{Tab, source_id, url};
use crate::{
    components::{
        button::button,
        table::{table, table_body, table_cell, table_head, table_header, table_row},
    },
    data,
};

const LIMIT: usize = 100;

#[query_params(error = bad_request)]
struct EventsQuery {
    name: Option<String>,
}

#[page(with(Tab::Events))]
async fn events_page(cx: &Cx) -> Result<impl View> {
    let id = *source_id(cx)?;
    let q = query_params::<EventsQuery>(cx)?;
    let names = data::sql(
        cx,
        id,
        "SELECT name, count(*) AS n FROM events GROUP BY name ORDER BY n DESC, name",
        200,
    )
    .await?;
    let names: Vec<(String, String)> = names
        .rows
        .iter()
        .map(|r| (data::cell(r.get("name")), data::cell(r.get("n"))))
        .collect();
    let selected = q
        .name
        .clone()
        .filter(|n| names.iter().any(|(name, _)| name == n));
    let filter = match &selected {
        Some(n) => format!("WHERE name = '{}' ", n.replace('\'', "''")),
        None => String::new(),
    };
    let recent = data::sql(
        cx,
        id,
        &format!(
            "SELECT timestamp, name, kind, url, properties FROM events {filter}\
             ORDER BY timestamp DESC LIMIT {LIMIT}"
        ),
        LIMIT,
    )
    .await?;
    let sql_link = format!(
        "{}?q=SELECT+*+FROM+events+ORDER+BY+timestamp+DESC+LIMIT+100",
        url(id, "/sql")
    );
    Ok(view! {
        <form
            method="get"
            class="mb-6 flex flex-wrap items-end gap-3"
            aria-label="Filter events"
        >
            <label class="grid gap-1 text-sm">
                <span class="text-muted-foreground">"Event name"</span>
                <select
                    name="name"
                    class="h-9 rounded-md border border-input bg-transparent px-3 text-sm"
                >
                    <option value="">"All events"</option>
                    for (name, n) in &names {
                        <option value=(name) selected=(Some(name) == selected.as_ref())>
                            (name)
                            " ("
                            (n)
                            ")"
                        </option>
                    }
                </select>
            </label>
            button(attrs: attributes! { type="submit" }, "Show")
            <a
                class="ml-auto text-sm underline-offset-4 hover:underline"
                href=(sql_link)
            >
                "Open in SQL"
            </a>
        </form>
        if recent.rows.is_empty() {
            <p class="text-sm text-muted-foreground">
                "No events yet. Send them to "
                <code class="font-mono">"/api/v1/events"</code>
                " with an ingest key from the "
                <a class="underline" href=(url(id, "/keys"))>"Keys"</a>
                " tab."
            </p>
        } else {
            <p class="mb-2 text-sm text-muted-foreground">
                "Latest "
                (recent.rows.len())
                ", newest first."
            </p>
            <div class="overflow-x-auto rounded-md border border-border">
                table(
                    table_header(
                        table_row(
                            table_head("Time")
                            table_head("Name")
                            table_head("Kind")
                            table_head("URL")
                            table_head("Properties")
                        )
                    )
                    table_body(
                        for r in &recent.rows {
                            table_row(
                                table_cell(
                                    attrs: attributes! { class="whitespace-nowrap tabular-nums" },
                                    match data::time_cell(r.get("timestamp")) {
                                        Some(t) => {
                                            <time
                                                datetime=(t.to_rfc3339())
                                                data-ts=(t.timestamp())
                                                data-fmt="datetime"
                                            >
                                                (t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                                            </time>
                                        }
                                        None => { (data::cell(r.get("timestamp"))) }
                                    }
                                )
                                table_cell(
                                    attrs: attributes! { class="font-mono" },
                                    (data::cell(r.get("name")))
                                )
                                table_cell((data::cell(r.get("kind"))))
                                table_cell(
                                    attrs: attributes! { class="max-w-48 truncate" },
                                    (data::cell(r.get("url")))
                                )
                                table_cell(
                                    attrs: attributes! { class="max-w-96 truncate font-mono text-xs" },
                                    (data::cell(r.get("properties")))
                                )
                            )
                        }
                    )
                )
            </div>
        }
    })
}
