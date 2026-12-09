//! Hero mascot with an idle float and a scroll-linked swim, both in CSS
//! (`.mascot-bob` and `.mascot-parallax` in `styles.css`).

use topcoat::{
    Result,
    asset::{Asset, asset},
    context::Cx,
    view::{View, component, view},
};

pub const MASCOT: Asset = asset!("assets/mascot.png");

/// Teal and purple mantis shrimp for the home hero. The wrapper swims up and
/// tips as the page scrolls; the image keeps its idle bob, so the two
/// transforms do not fight.
#[component]
pub async fn hero_mascot(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <div class="mascot-parallax will-change-transform">
            <img
                src=(MASCOT)
                alt="Stomatopod mascot - a teal and purple mantis shrimp"
                width="320"
                height="320"
                class="mascot-bob w-44 sm:w-56 lg:w-72 h-auto drop-shadow-[0_18px_40px_rgba(45,212,191,0.22)] select-none pointer-events-none"
                decoding="async"
                draggable="false"
            >
        </div>
    })
}
