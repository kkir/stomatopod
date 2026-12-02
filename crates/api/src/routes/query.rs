//! SQL over one source, and saved queries.
//!
//! `POST /api/v1/sources/{site}/sql` runs a read-only DataFusion query that
//! can see two tables, `events` and `metrics`, holding only that source's
//! data. Saved queries are named SQL kept per source and run by name.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{Extension, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use stomatopod_core::{
    domain::saved_query::{validate_saved_query_name, SavedQuery, MAX_SAVED_QUERY_SQL},
    error::StoreError,
    query::sql::{DEFAULT_SQL_ROWS, MAX_SQL_ROWS},
};

use crate::{
    middleware::auth::Principal, routes::analytics::resolve_authorized_site, state::AppState,
};

fn error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

fn store_error(e: StoreError) -> Response {
    match e {
        StoreError::Query(msg) => error(StatusCode::BAD_REQUEST, msg),
        other => error(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

/// Body of `POST /sql`.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct SqlBody {
    /// One read-only SQL statement over the `events` and `metrics` tables.
    pub sql: String,
    /// Most rows to return (default 1,000, at most 10,000).
    pub limit: Option<usize>,
}

/// Body of `POST /queries/{name}/run`.
#[derive(Deserialize, Default, utoipa::ToSchema)]
pub struct RunSavedBody {
    pub limit: Option<usize>,
}

/// Body of `PUT /queries/{name}`.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct SaveQueryBody {
    pub sql: String,
    pub description: Option<String>,
}

/// OpenAPI mirror of a query result.
#[derive(Serialize, utoipa::ToSchema)]
pub struct SqlResultSchema {
    /// `[{"name": "...", "data_type": "..."}]`, in select order.
    #[schema(value_type = Vec<Object>)]
    pub columns: Vec<serde_json::Value>,
    /// One JSON object per row, keyed by column name.
    #[schema(value_type = Vec<Object>)]
    pub rows: Vec<serde_json::Value>,
    /// True when more rows matched than `limit`.
    pub truncated: bool,
    pub elapsed_ms: u64,
}

/// OpenAPI mirror of a saved query.
#[derive(Serialize, utoipa::ToSchema)]
pub struct SavedQuerySchema {
    pub id: String,
    pub site_id: String,
    pub name: String,
    pub sql: String,
    pub description: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

async fn run(state: &AppState, source_id: Ulid, sql: &str, limit: Option<usize>) -> Response {
    if sql.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "sql is required");
    }
    let limit = limit.unwrap_or(DEFAULT_SQL_ROWS);
    if limit == 0 || limit > MAX_SQL_ROWS {
        return error(
            StatusCode::BAD_REQUEST,
            format!("limit must be between 1 and {MAX_SQL_ROWS}"),
        );
    }
    match state.backend.run_sql(source_id, sql, limit).await {
        Ok(result) => Json(result).into_response(),
        Err(e) => store_error(e),
    }
}

/// POST /api/v1/sources/:site/sql — run read-only SQL over one source.
#[utoipa::path(
    post,
    path = "/api/v1/sources/{site}/sql",
    tag = "query",
    security(("read_key" = [])),
    params(("site" = String, Path, description = "Source ULID or domain")),
    request_body = SqlBody,
    responses(
        (status = 200, description = "Query result", body = SqlResultSchema),
        (status = 400, description = "Invalid or refused SQL, or the query timed out"),
        (status = 403, description = "Out of scope"),
        (status = 404, description = "Unknown source")
    )
)]
pub async fn run_sql(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path(site): Path<String>,
    Json(body): Json<SqlBody>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    run(&state, source_id, &body.sql, body.limit).await
}

/// GET /api/v1/sources/:site/queries — saved queries for a source.
#[utoipa::path(
    get,
    path = "/api/v1/sources/{site}/queries",
    tag = "query",
    security(("read_key" = [])),
    params(("site" = String, Path, description = "Source ULID or domain")),
    responses(
        (status = 200, description = "Saved queries", body = Vec<SavedQuerySchema>),
        (status = 403, description = "Out of scope"),
        (status = 404, description = "Unknown source")
    )
)]
pub async fn list_queries(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path(site): Path<String>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    match state.meta.list_saved_queries(source_id).await {
        Ok(list) => Json(serde_json::json!({ "queries": list })).into_response(),
        Err(e) => store_error(e),
    }
}

/// GET /api/v1/sources/:site/queries/:name — one saved query.
#[utoipa::path(
    get,
    path = "/api/v1/sources/{site}/queries/{name}",
    tag = "query",
    security(("read_key" = [])),
    params(
        ("site" = String, Path, description = "Source ULID or domain"),
        ("name" = String, Path, description = "Saved query name")
    ),
    responses(
        (status = 200, description = "Saved query", body = SavedQuerySchema),
        (status = 404, description = "Unknown source or query")
    )
)]
pub async fn get_query(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path((site, name)): Path<(String, String)>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    match state.meta.get_saved_query(source_id, &name).await {
        Ok(Some(q)) => Json(q).into_response(),
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            format!("no saved query named {name}"),
        ),
        Err(e) => store_error(e),
    }
}

/// PUT /api/v1/sources/:site/queries/:name — create or replace a saved query.
#[utoipa::path(
    put,
    path = "/api/v1/sources/{site}/queries/{name}",
    tag = "query",
    security(("read_key" = [])),
    params(
        ("site" = String, Path, description = "Source ULID or domain"),
        ("name" = String, Path, description = "Saved query name: letters, digits, '.', '_' and '-'")
    ),
    request_body = SaveQueryBody,
    responses(
        (status = 200, description = "Saved", body = SavedQuerySchema),
        (status = 400, description = "Invalid name or SQL"),
        (status = 403, description = "Out of scope"),
        (status = 404, description = "Unknown source")
    )
)]
pub async fn save_query(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path((site, name)): Path<(String, String)>,
    Json(body): Json<SaveQueryBody>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(e) = validate_saved_query_name(&name) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    if body.sql.trim().is_empty() {
        return error(StatusCode::BAD_REQUEST, "sql is required");
    }
    if body.sql.len() > MAX_SAVED_QUERY_SQL {
        return error(
            StatusCode::BAD_REQUEST,
            format!("sql is longer than {MAX_SAVED_QUERY_SQL} bytes"),
        );
    }
    let now = Utc::now();
    let q = SavedQuery {
        id: Ulid::new(),
        site_id: source_id,
        name,
        sql: body.sql,
        description: body.description.filter(|d| !d.trim().is_empty()),
        created_at: now,
        updated_at: now,
    };
    match state.meta.upsert_saved_query(&q).await {
        Ok(saved) => Json(saved).into_response(),
        Err(e) => store_error(e),
    }
}

/// DELETE /api/v1/sources/:site/queries/:name — remove a saved query.
#[utoipa::path(
    delete,
    path = "/api/v1/sources/{site}/queries/{name}",
    tag = "query",
    security(("read_key" = [])),
    params(
        ("site" = String, Path, description = "Source ULID or domain"),
        ("name" = String, Path, description = "Saved query name")
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Unknown source or query")
    )
)]
pub async fn delete_query(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path((site, name)): Path<(String, String)>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    match state.meta.delete_saved_query(source_id, &name).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error(
            StatusCode::NOT_FOUND,
            format!("no saved query named {name}"),
        ),
        Err(e) => store_error(e),
    }
}

/// POST /api/v1/sources/:site/queries/:name/run — run a saved query.
#[utoipa::path(
    post,
    path = "/api/v1/sources/{site}/queries/{name}/run",
    tag = "query",
    security(("read_key" = [])),
    params(
        ("site" = String, Path, description = "Source ULID or domain"),
        ("name" = String, Path, description = "Saved query name")
    ),
    request_body(content = RunSavedBody, description = "Optional; `{}` or no body uses the default limit"),
    responses(
        (status = 200, description = "Query result", body = SqlResultSchema),
        (status = 400, description = "The saved SQL failed"),
        (status = 404, description = "Unknown source or query")
    )
)]
pub async fn run_query(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path((site, name)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let saved = match state.meta.get_saved_query(source_id, &name).await {
        Ok(Some(q)) => q,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                format!("no saved query named {name}"),
            )
        }
        Err(e) => return store_error(e),
    };
    // The body is optional: no body, `{}` and `{"limit": n}` all work.
    let limit = if body.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        match serde_json::from_slice::<RunSavedBody>(&body) {
            Ok(b) => b.limit,
            Err(e) => return error(StatusCode::BAD_REQUEST, format!("invalid body: {e}")),
        }
    };
    run(&state, source_id, &saved.sql, limit).await
}
