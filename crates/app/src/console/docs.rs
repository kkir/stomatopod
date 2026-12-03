//! `/docs`: the bundled documentation, with a table of contents.

use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{Unescaped, View, view},
};

use crate::api::{self, types::DocsHtml};

#[page]
async fn docs_page(cx: &Cx) -> Result<impl View> {
    let docs: DocsHtml = api::get(cx, "/api/v1/docs").await?;
    // Rendered from the Markdown compiled into this binary, not user input.
    let body = Unescaped::new_unchecked(docs.html);
    Ok(view! {
        <div class="grid gap-8 lg:grid-cols-[14rem_1fr]">
            <nav aria-label="On this page" class="text-sm lg:sticky lg:top-6 lg:self-start">
                <p class="mb-2 font-semibold">"On this page"</p>
                <ul class="grid gap-1">
                    for item in docs.toc.iter().filter(|t| t.level <= 3) {
                        <li class=(if item.level == 3 { "pl-3" } else { "" })>
                            <a
                                class="text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                                href=(format!("#{}", item.slug))
                            >
                                (&item.text)
                            </a>
                        </li>
                    }
                </ul>
            </nav>
            <article class="docs min-w-0">(body)</article>
        </div>
    })
}
