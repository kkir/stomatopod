//! `/console`: the shell layout and the sources list.

use serde::Deserialize;
use stomatopod_api::routes::sites::build_site;
use stomatopod_core::domain::site::{Site, SourceKind};
use topcoat::{
    Result,
    context::Cx,
    router::{Slot, content::Form, error::see_other, layout, page},
    tailwind,
    view::{View, attributes, component, view},
};
use ulid::Ulid;

use crate::{
    components::{
        button::button,
        card::{card, card_content, card_description, card_header, card_title},
        input::input,
        label::label,
    },
    data,
};

pub mod source_id;

#[layout]
async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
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
                        <a href=(crate::MOUNT) class="font-semibold tracking-tight">
                            "Stomatopod"
                        </a>
                        <nav
                            class="flex gap-4 text-sm text-muted-foreground"
                            aria-label="Main"
                        >
                            <a href=(crate::MOUNT) class="hover:text-foreground">
                                "Sources"
                            </a>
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

const KINDS: [(&str, &str); 4] = [
    ("http", "HTTP API (events and metrics)"),
    ("otlp", "OpenTelemetry (OTLP metrics)"),
    ("web", "Website (browser tracker)"),
    ("file", "File upload"),
];
