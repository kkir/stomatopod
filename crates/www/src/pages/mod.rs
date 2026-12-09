//! The site's routes and the shell layout around every page.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{RouterBuilder, Slot, layout, request},
    tailwind,
    view::{Unescaped, View, view},
};

use crate::{
    components::GITHUB_URL,
    seo::{self, PageMeta},
};

mod compare;
mod features;
mod get_started;
mod home;
mod not_found;

/// Every page under the shell. Paths are slash-canonical, matching the files
/// the static build writes (`features/index.html` serves `/features/`).
pub fn routes() -> RouterBuilder {
    topcoat::router::Router::builder()
        .layout(shell)
        .page(home::home_page)
        .page(features::features_page)
        .page(compare::compare_page)
        .page(get_started::get_started_page)
        .page(not_found::not_found_page)
}

/// Primary navigation: `(href, label)`.
const NAV: [(&str, &str); 4] = [
    ("/", "Home"),
    ("/features/", "Features"),
    ("/compare/", "Compare"),
    ("/get-started/", "Get started"),
];

const NAV_LINK: &str = "px-2.5 py-1.5 rounded-md text-[13px] font-semibold no-underline text-muted-1 hover:text-text-1 aria-[current=page]:text-text-1 aria-[current=page]:bg-teal-soft";
const FOOTER_LINK: &str = "text-muted-1 hover:text-teal-hi no-underline";

#[layout("/")]
async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let meta = *context::<PageMeta>(cx);
    let path = request::uri(cx).path().to_owned();
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                page_head(meta: meta)
                <meta name="theme-color" content="#04080b">
                <meta name="color-scheme" content="dark">
                <link rel="preconnect" href="https://fonts.googleapis.com">
                <link rel="preconnect" href="https://fonts.gstatic.com" crossorigin="anonymous">
                <link
                    rel="stylesheet"
                    href="https://fonts.googleapis.com/css2?family=Space+Grotesk:wght@500;600;700&display=swap"
                >
                <link rel="stylesheet" href=(tailwind::stylesheet!())>
            </head>
            <body>
                <a class="skip-link focus:skip-link-focus" href="#main-content">"Skip to main content"</a>
                <div class="min-h-dvh flex flex-col bg-bg font-ui text-text-1">
                    <header
                        class="sticky top-0 z-30 border-b border-border-1 bg-bg-2/75 backdrop-blur-lg"
                        aria-label="Site"
                    >
                        <div class="mx-auto flex max-w-5xl items-center justify-between gap-4 px-4 py-3 sm:px-6">
                            <a
                                class="inline-flex items-center gap-2.5 font-display font-bold text-[15px] sm:text-base tracking-tight text-text-1 no-underline"
                                href="/"
                                aria-label="Stomatopod home"
                            >
                                <span class="bg-iri inline-block h-3.25 w-3.25 rounded-sm shrink-0" aria-hidden="true"></span>
                                <span>"Stomatopod"</span>
                            </a>
                            <nav class="flex items-center gap-1 sm:gap-2" aria-label="Primary">
                                for (href, label) in NAV {
                                    <a
                                        class=(NAV_LINK)
                                        href=(href)
                                        if path == href {
                                            aria-current="page"
                                        }
                                    >
                                        (label)
                                    </a>
                                }
                                <a
                                    class="hidden sm:inline-flex ml-1 items-center px-[13px] py-1.5 rounded-[10px] text-[13px] font-semibold tracking-tight bg-grad-btn text-[#032621] shadow-glow no-underline hover:-translate-y-px transition-transform"
                                    href=(GITHUB_URL)
                                    target="_blank"
                                    rel="noopener noreferrer"
                                >
                                    "GitHub"
                                </a>
                            </nav>
                        </div>
                    </header>
                    <main id="main-content" class="flex-1 min-w-0" tabindex="-1">(slot)</main>
                    <footer class="border-t border-border-1 bg-bg-2/40">
                        <div class="mx-auto max-w-5xl px-4 sm:px-6 py-8 flex flex-col sm:flex-row sm:items-center sm:justify-between gap-4 text-[13px] text-muted-1">
                            <p>
                                "Stomatopod - self-hosted events and metrics. "
                                <span class="text-muted-2">"AGPL-3.0 licensed."</span>
                            </p>
                            <div class="flex flex-wrap gap-4">
                                for (href, label) in &NAV[1..] {
                                    <a class=(FOOTER_LINK) href=(*href)>(*label)</a>
                                }
                                <a class=(FOOTER_LINK) href=(GITHUB_URL) target="_blank" rel="noopener noreferrer">
                                    "GitHub"
                                </a>
                            </div>
                        </div>
                    </footer>
                </div>
            </body>
        </html>
    })
}

/// Unique title, description, apex canonical, and Open Graph tags for one
/// page.
///
/// The error document (`PageMeta::indexable() == false`) emits
/// `noindex, follow` and omits `rel=canonical` and `og:url`, so it cannot
/// claim a marketing URL.
#[topcoat::view::component]
async fn page_head(cx: &Cx, meta: PageMeta) -> Result<impl View> {
    let canonical = meta.canonical();
    let og_image = meta.og_image();
    let indexable = meta.indexable();
    // A constant built from `seo`, not user input; JSON has no `</`.
    let json_ld = (meta == seo::HOME).then(|| Unescaped::new_unchecked(seo::home_json_ld()));
    Ok(view! {
        <title>(meta.title)</title>
        <meta name="description" content=(meta.description)>
        if indexable {
            <link rel="canonical" href=(&canonical)>
        } else {
            <meta name="robots" content=(seo::NOT_FOUND_ROBOTS)>
        }
        <meta property="og:title" content=(meta.title)>
        <meta property="og:description" content=(meta.description)>
        if indexable {
            <meta property="og:url" content=(&canonical)>
        }
        <meta property="og:type" content="website">
        <meta property="og:image" content=(&og_image)>
        <meta property="og:image:type" content=(seo::OG_IMAGE_TYPE)>
        <meta property="og:image:width" content=(seo::OG_IMAGE_WIDTH)>
        <meta property="og:image:height" content=(seo::OG_IMAGE_HEIGHT)>
        <meta property="og:image:alt" content=(seo::OG_IMAGE_ALT)>
        <meta name="twitter:card" content=(seo::TWITTER_CARD)>
        <meta name="twitter:image" content=(&og_image)>
        if let Some(json_ld) = json_ld {
            <script type="application/ld+json">(json_ld)</script>
        }
    })
}
