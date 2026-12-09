use topcoat::{
    Result,
    context::Cx,
    view::{Attributes, Child, View, class, component, view},
};

/// The iridescent tick before a card or section title.
#[component]
pub async fn title_mark(cx: &Cx) -> Result<impl View> {
    Ok(view! {
        <span
            class="inline-block w-[3px] h-3.5 rounded-sm bg-iri shadow-[0_0_8px_rgba(45,212,191,0.4)]"
            aria-hidden="true"
        ></span>
    })
}

/// A bordered panel with an optional marked title.
#[component]
pub async fn card(
    cx: &Cx,
    #[default] title: Option<&str>,
    #[default] mut attrs: Attributes,
    #[default] child: Child<'_>,
) -> Result<impl View> {
    Ok(view! {
        <div
            class=(class!(
                "relative bg-surface-1 border border-border-1 rounded-xl p-4 sm:p-6 shadow-sm shadow-inner-hi",
                attrs.remove("class"),
            ))
            (attrs)
        >
            if let Some(title) = title {
                <h2 class="mb-4 sm:mb-5 inline-flex items-center gap-2.5 text-[15px] font-semibold tracking-tight text-text-1">
                    title_mark()
                    (title)
                </h2>
            }
            (child)
        </div>
    })
}
