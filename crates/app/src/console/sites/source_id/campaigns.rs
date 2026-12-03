//! `/sites/{source_id}/campaigns`: visitors by UTM tag.

use topcoat::{
    Result,
    context::Cx,
    router::page,
    view::{View, view},
};

use super::{Tab, source_id, url};
use crate::{
    analytics::{
        Row, breakdown, filter_bar, fold_filter, range_bar, tabbed_card, traffic::api_url,
    },
    api::{
        self,
        types::{Campaigns, TopList},
    },
    data,
    query::Params,
};

/// `(URL value, label, filter field)`.
const DIMS: [(&str, &str, &str); 5] = [
    ("source", "Source", "utm_source"),
    ("medium", "Medium", "utm_medium"),
    ("campaign", "Campaign", "utm_campaign"),
    ("term", "Term", "utm_term"),
    ("content", "Content", "utm_content"),
];

#[page(with(Tab::Campaigns))]
async fn campaigns_page(cx: &Cx) -> Result<impl View> {
    let site = data::source(cx, *source_id(cx)?).await?;
    let params = Params::current(cx);
    let path = url(site.id, "/campaigns");
    fold_filter(&params, &path)?;
    let data: Campaigns = api::get(cx, &api_url(site, "campaigns", &params, &[])).await?;
    let active = DIMS
        .into_iter()
        .find(|d| Some(d.0) == params.get("utm"))
        .unwrap_or(DIMS[0]);
    let list: &TopList = match active.0 {
        "medium" => &data.utm_medium,
        "campaign" => &data.utm_campaign,
        "term" => &data.utm_term,
        "content" => &data.utm_content,
        _ => &data.utm_source,
    };
    let rows = list
        .rows
        .iter()
        .map(|r| Row {
            value: r.value.clone(),
            count: r.sessions,
            pct: r.pct,
            extra: None,
            spark: None,
        })
        .collect();
    let tabs = DIMS
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let p = if i == 0 {
                params.without("utm")
            } else {
                params.with("utm", d.0)
            };
            (d.1.to_string(), p.href(&path), d.0 == active.0)
        })
        .collect();
    Ok(view! {
        <div class="mb-4">range_bar(params: params.clone(), path: path.clone())</div>
        filter_bar(params: params.clone(), path: path.clone())
        tabbed_card(
            title: "Campaigns".to_string(),
            tabs: tabs,
            breakdown(
                rows: rows,
                value_header: format!("UTM {}", active.1.to_lowercase()),
                count_header: "Visitors".to_string(),
                field: Some(active.2.to_string()),
                params: params.clone(),
                path: path.clone(),
                empty: "No tagged visits in this range. UTM tags appear when visitors arrive from links with utm_source, utm_medium or utm_campaign parameters.".to_string()
            )
        )
    })
}
