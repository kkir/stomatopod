use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, class, view},
};

use crate::{
    components::{CTA_PRIMARY, EYEBROW},
    seo,
};

/// Source of the Pages error document.
///
/// The static build writes `404/index.html`. The Pages artifact step copies
/// that file to root `404.html` (the only custom-error filename Pages
/// honors) and deletes `404/`. Unknown paths and `/404/` then return HTTP
/// 404 with this body. Direct `GET /404.html` and clean-URL `GET /404`
/// stay HTTP 200 on GitHub Pages because the error file exists; the body
/// is still `noindex, follow` and is not in the sitemap.
#[page("/404/", with(seo::NOT_FOUND))]
pub async fn not_found_page(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="mx-auto max-w-5xl px-4 sm:px-6 py-20 sm:py-28 text-center">
            <p class=(class!(EYEBROW, "mb-3"))>"404"</p>
            <h1 class="font-display font-bold text-3xl sm:text-4xl tracking-tight text-text-1">
                "Page not found"
            </h1>
            <p class="mt-4 text-muted-1 text-[14px]">"That URL is not a page on this site."</p>
            <div class="mt-8">
                <a class=(CTA_PRIMARY) href="/">"Back home"</a>
            </div>
        </div>
    })
}
