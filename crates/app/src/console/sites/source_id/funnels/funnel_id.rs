//! `/sites/{source_id}/funnels/{funnel_id}`: how far sessions got.

use http::Method;
use topcoat::{
    Result,
    context::Cx,
    router::{error::see_other, module_param, page},
    view::{View, attributes, view},
};
use ulid::Ulid;

use super::super::{Tab, source_id, url};
use crate::{
    analytics::{range_bar, traffic::api_url},
    api::{
        self,
        types::{FunnelResult, FunnelsList},
    },
    components::{
        button::{ButtonSize, ButtonVariant, button},
        card::{card, card_content, card_header, card_title},
    },
    data,
    query::Params,
};

module_param!(pub funnel_id: Ulid else not_found);

#[page(with(Tab::Funnels))]
async fn funnel_page(cx: &Cx) -> Result<impl View> {
    let site = data::source(cx, *source_id(cx)?).await?;
    let fid = *funnel_id(cx)?;
    // The API runs the funnel with the range only; filters don't apply.
    let params = Params::current(cx).api().without("filter");
    let path = url(site.id, &format!("/funnels/{fid}"));
    let list: FunnelsList = api::get(cx, &format!("/api/v1/sites/{}/funnels", site.id)).await?;
    let name = list
        .funnels
        .iter()
        .find(|f| f.id == fid.to_string())
        .map(|f| f.name.clone())
        .unwrap_or_else(|| "Funnel".into());
    let result: FunnelResult =
        api::get(cx, &api_url(site, &format!("funnels/{fid}"), &params, &[])).await?;
    let first = result.steps.first().map_or(0, |s| s.sessions).max(1) as f64;
    Ok(view! {
        <div class="mb-4 flex flex-wrap items-center justify-between gap-3">
            <a
                href=(url(site.id, "/funnels"))
                class="text-sm text-muted-foreground hover:text-foreground"
            >
                "← Funnels"
            </a>
            range_bar(params: params.clone(), path: path.clone())
        </div>
        card(
            card_header(card_title((&name)))
            card_content(
                if result.steps.is_empty() {
                    <p class="text-sm text-muted-foreground">"No sessions in this range."</p>
                } else {
                    <ol class="grid gap-4">
                        for (i, s) in result.steps.iter().enumerate() {
                            <li>
                                <div class="mb-1 flex flex-wrap items-baseline justify-between gap-2 text-sm">
                                    <span class="font-medium">(i + 1)". "(&s.name)</span>
                                    <span class="tabular-nums text-muted-foreground">
                                        (s.sessions)
                                        " sessions · "
                                        (format!("{:.1}%", s.conversion_rate))
                                        " of the first step"
                                        if i > 0 {
                                            " · "
                                            (format!("{:.1}%", s.drop_off_rate))
                                            " dropped"
                                        }
                                    </span>
                                </div>
                                <div class="h-3 rounded bg-muted" aria-hidden="true">
                                    <div
                                        class="h-3 rounded bg-chart-1"
                                        style=(format!("width: {:.1}%", s.sessions as f64 / first * 100.0))
                                    ></div>
                                </div>
                            </li>
                        }
                    </ol>
                }
            )
        )
        <form method="post" class="mt-6">
            button(
                variant: ButtonVariant::Outline,
                size: ButtonSize::Sm,
                attrs: attributes! { type="submit" },
                "Delete funnel"
            )
        </form>
    })
}

/// Delete the funnel, then go back to the list.
#[page(POST, with(Tab::Funnels))]
async fn delete_funnel(cx: &Cx) -> Result<impl View> {
    let id = *source_id(cx)?;
    let fid = *funnel_id(cx)?;
    let _: std::result::Result<serde_json::Value, String> = api::send_empty(
        cx,
        Method::DELETE,
        &format!("/api/v1/sites/{id}/funnels/{fid}"),
    )
    .await?;
    Err::<(), _>(see_other(url(id, "/funnels")).into())
}
