//! Storage access shared by console pages.

use std::sync::Arc;

use stomatopod_api::state::AppState;
use stomatopod_core::domain::site::Site;
use topcoat::{
    Result,
    context::{Cx, context, memoize},
    router::error::RouterErrorExt,
};
use ulid::Ulid;

pub fn state(cx: &Cx) -> &Arc<AppState> {
    context::<Arc<AppState>>(cx)
}

/// Every active source of the appliance's (single) organization, by name.
pub async fn sources(cx: &Cx) -> Result<Vec<Site>> {
    let st = state(cx);
    let orgs = st.meta.list_orgs().await?;
    let Some(org) = orgs.first() else {
        return Ok(Vec::new());
    };
    let mut sites = st.meta.list_sites(org.id).await?;
    sites.retain(|s| s.is_active);
    sites.sort_by_key(|s| s.name.to_lowercase());
    Ok(sites)
}

/// The appliance's organization; setup creates exactly one.
pub async fn org_id(cx: &Cx) -> Result<Ulid> {
    let orgs = state(cx).meta.list_orgs().await?;
    Ok(orgs.first().map(|o| o.id).ok_or_not_found()?)
}

/// The source with this id, or 404.
#[memoize(as_ref)]
pub async fn source(cx: &Cx, id: Ulid) -> Result<Site> {
    Ok(state(cx).meta.get_site(id).await?.ok_or_not_found()?)
}

/// Run read-only SQL against one source.
pub async fn sql(
    cx: &Cx,
    source: Ulid,
    sql: &str,
    limit: usize,
) -> Result<stomatopod_core::query::sql::SqlQueryResult> {
    Ok(state(cx).backend.run_sql(source, sql, limit).await?)
}

/// A JSON cell as display text: strings unquoted, null empty.
pub fn cell(v: Option<&serde_json::Value>) -> String {
    match v {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Parse an RFC 3339 cell from a SQL result.
pub fn time_cell(v: Option<&serde_json::Value>) -> Option<chrono::DateTime<chrono::Utc>> {
    let s = v?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&chrono::Utc))
}

/// "3 minutes ago"-style age of a timestamp.
pub fn ago(t: chrono::DateTime<chrono::Utc>) -> String {
    let secs = (chrono::Utc::now() - t).num_seconds().max(0);
    let (n, unit) = match secs {
        0..60 => return "just now".into(),
        60..3600 => (secs / 60, "minute"),
        3600..86_400 => (secs / 3600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}
