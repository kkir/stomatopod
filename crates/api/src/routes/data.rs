//! General data API: batch event ingest, metric ingest, file import, and
//! metric reads. Ingest endpoints take a source-bound ingest key
//! (`Authorization: Bearer sk_live_…`); reads use the normal API auth.

use std::{collections::BTreeMap, sync::Arc};

use axum::{
    body::Bytes,
    extract::{Extension, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use axum_extra::extract::Query as FormQuery;
use chrono::Utc;
use serde::Deserialize;
use tracing::warn;
use ulid::Ulid;

use stomatopod_core::{
    domain::{
        api_key::{ApiKey, ApiKeyScope},
        metric::MetricPoint,
    },
    query::{
        metrics::{MetricAgg, MetricSeriesQuery, TagFilter},
        pageviews::TimeRange,
    },
};
use stomatopod_ingest::{
    handler::{handle_server_ingest, ServerEventPayload},
    import::{
        parse_events_ndjson, parse_metrics_csv, parse_metrics_ndjson, parse_tag_pairs, ImportFormat,
    },
    metrics::{build_points, parse_timestamp_str, MetricsBody, RowError, MAX_POINTS_PER_REQUEST},
    otlp::{self, OtlpEncoding},
};

use crate::{
    middleware::auth::Principal,
    routes::{
        analytics::resolve_authorized_site,
        api::{resolve_api_key, touch_api_key},
    },
    state::AppState,
};

/// Maximum events accepted in one `POST /api/v1/events` request.
pub const MAX_EVENTS_PER_REQUEST: usize = 1_000;
/// Points per store hand-off during imports, so one big file does not sit in
/// a single channel message.
const IMPORT_CHUNK: usize = 10_000;

fn error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

fn row_error(e: RowError) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": e.message, "row": e.row })),
    )
        .into_response()
}

fn accepted(n: usize) -> Response {
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({ "accepted": n })),
    )
        .into_response()
}

/// Resolve the source bound to an ingest key in the `Authorization` header.
#[allow(clippy::result_large_err)]
pub(crate) async fn ingest_source(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Result<Ulid, Response> {
    let unauthorized = || error(StatusCode::UNAUTHORIZED, "a source ingest key is required");
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .ok_or_else(unauthorized)?;
    let entry = match resolve_api_key(state, &ApiKey::hash(bearer)).await {
        Ok(Some(e)) => e,
        Ok(None) => return Err(unauthorized()),
        Err(e) => {
            warn!("api key lookup error: {e}");
            return Err(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "key lookup failed",
            ));
        }
    };
    match (entry.scope, entry.site_id) {
        (ApiKeyScope::Ingest, Some(source_id)) => {
            touch_api_key(state, entry.key_id);
            Ok(source_id)
        }
        _ => Err(unauthorized()),
    }
}

#[allow(clippy::result_large_err)]
pub(crate) async fn store_points(
    state: &AppState,
    points: Vec<MetricPoint>,
) -> Result<usize, Response> {
    let n = points.len();
    let mut points = points;
    while !points.is_empty() {
        let rest = points.split_off(points.len().min(IMPORT_CHUNK));
        if let Err(e) = state.backend.ingest_metrics(points).await {
            warn!("metric ingest failed: {e}");
            return Err(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "storage unavailable",
            ));
        }
        points = rest;
    }
    Ok(n)
}

#[allow(clippy::result_large_err)]
async fn store_events(
    state: &AppState,
    source_id: Ulid,
    events: Vec<ServerEventPayload>,
) -> Result<usize, Response> {
    let n = events.len();
    for (row, e) in events.into_iter().enumerate() {
        let status = handle_server_ingest(&state.ingest_tx, source_id, e).await;
        if !status.is_success() {
            return Err((
                status,
                Json(serde_json::json!({ "error": "event rejected", "row": row })),
            )
                .into_response());
        }
    }
    Ok(n)
}

// ---- Ingest ----

/// `POST /api/v1/metrics` body: `{"points": [...]}` or a bare array.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct MetricPointBody {
    /// Series name: letters, digits and `. _ - / :`.
    pub name: String,
    pub value: f64,
    /// Seconds, milliseconds, microseconds or nanoseconds since the epoch, or an RFC 3339
    /// string. Defaults to receive time.
    #[schema(value_type = Option<String>)]
    pub timestamp: Option<serde_json::Value>,
    /// String tags, e.g. `{"host": "web-1"}`.
    pub tags: Option<BTreeMap<String, String>>,
}

/// POST /api/v1/metrics — ingest up to 10,000 metric points.
#[utoipa::path(
    post,
    path = "/api/v1/metrics",
    tag = "ingest",
    security(("ingest_key" = [])),
    request_body = Vec<MetricPointBody>,
    responses(
        (status = 202, description = "Points accepted"),
        (status = 400, description = "A point was invalid; nothing was stored"),
        (status = 401, description = "Missing or invalid ingest key")
    )
)]
pub async fn post_metrics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<MetricsBody>,
) -> Response {
    let source_id = match ingest_source(&state, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let payloads = body.into_points();
    if payloads.len() > MAX_POINTS_PER_REQUEST {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("at most {MAX_POINTS_PER_REQUEST} points per request"),
        );
    }
    let points = match build_points(source_id, payloads, Utc::now()) {
        Ok(p) => p,
        Err(e) => return row_error(e),
    };
    match store_points(&state, points).await {
        Ok(n) => accepted(n),
        Err(r) => r,
    }
}

/// Most metric points one OTLP export may expand into.
pub const MAX_OTLP_POINTS: usize = 100_000;

/// POST /v1/metrics — OpenTelemetry OTLP/HTTP metrics export.
///
/// Point an OTLP exporter at the server root (e.g.
/// `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=https://host/v1/metrics`) with an
/// `Authorization: Bearer sk_live_…` header. Accepts protobuf or JSON, gzip
/// or plain. Points that cannot be stored are reported as a partial success.
#[utoipa::path(
    post,
    path = "/v1/metrics",
    tag = "ingest",
    security(("ingest_key" = [])),
    request_body(
        content = String,
        description = "OTLP ExportMetricsServiceRequest (application/x-protobuf or application/json)"
    ),
    responses(
        (status = 200, description = "ExportMetricsServiceResponse, in the request's encoding"),
        (status = 400, description = "Body could not be decoded"),
        (status = 401, description = "Missing or invalid ingest key"),
        (status = 415, description = "Content-Type is not protobuf or JSON")
    )
)]
pub async fn post_otlp_metrics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let source_id = match ingest_source(&state, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some(encoding) = OtlpEncoding::from_content_type(content_type) else {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/x-protobuf or application/json",
        );
    };
    let req = match otlp::decode_request(&body, encoding) {
        Ok(r) => r,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let converted = otlp::convert(&req, source_id, Utc::now());
    if converted.points.len() > MAX_OTLP_POINTS {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("at most {MAX_OTLP_POINTS} points per export; lower the exporter batch size"),
        );
    }
    if let Err(r) = store_points(&state, converted.points).await {
        return r;
    }
    let bytes = otlp::encode_response(converted.rejected, converted.first_error, encoding);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, encoding.content_type())],
        bytes,
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum EventsBody {
    Wrapped { events: Vec<ServerEventPayload> },
    Bare(Vec<ServerEventPayload>),
}

/// POST /api/v1/events — ingest up to 1,000 events in one request.
#[utoipa::path(
    post,
    path = "/api/v1/events",
    tag = "ingest",
    security(("ingest_key" = [])),
    request_body = Vec<crate::routes::api::ServerIngestBody>,
    responses(
        (status = 202, description = "Events accepted"),
        (status = 400, description = "An event was invalid"),
        (status = 401, description = "Missing or invalid ingest key")
    )
)]
pub async fn post_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<EventsBody>,
) -> Response {
    let source_id = match ingest_source(&state, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let events = match body {
        EventsBody::Wrapped { events } | EventsBody::Bare(events) => events,
    };
    if events.len() > MAX_EVENTS_PER_REQUEST {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("at most {MAX_EVENTS_PER_REQUEST} events per request"),
        );
    }
    if let Some(row) = events.iter().position(|e| e.name.trim().is_empty()) {
        return row_error(RowError {
            row,
            message: "event name is empty".into(),
        });
    }
    match store_events(&state, source_id, events).await {
        Ok(n) => accepted(n),
        Err(r) => r,
    }
}

// ---- Import ----

#[derive(Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImportParams {
    /// `csv` or `ndjson`. Defaults from `Content-Type`, then `csv`.
    pub format: Option<String>,
    /// Repeatable `key:value` tag added to every imported point.
    #[serde(default)]
    pub tag: Vec<String>,
}

fn import_format(params: &ImportParams, headers: &HeaderMap) -> Result<ImportFormat, &'static str> {
    if let Some(f) = params.format.as_deref() {
        return ImportFormat::parse(f).ok_or("format must be csv or ndjson");
    }
    Ok(headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(ImportFormat::from_content_type)
        .unwrap_or(ImportFormat::Csv))
}

/// POST /api/v1/import/metrics — load a CSV or NDJSON file of metric points.
///
/// CSV may be "long" (`timestamp,name,value[,tag columns…]`) or "wide"
/// (`timestamp,<metric>,<metric>…`). All rows are validated before anything
/// is stored; an error names the failing line.
#[utoipa::path(
    post,
    path = "/api/v1/import/metrics",
    tag = "ingest",
    security(("ingest_key" = [])),
    params(ImportParams),
    request_body(content = String, content_type = "text/csv"),
    responses(
        (status = 202, description = "Points accepted"),
        (status = 400, description = "A row was invalid; nothing was stored"),
        (status = 401, description = "Missing or invalid ingest key")
    )
)]
pub async fn import_metrics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    FormQuery(params): FormQuery<ImportParams>,
    body: Bytes,
) -> Response {
    let source_id = match ingest_source(&state, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let format = match import_format(&params, &headers) {
        Ok(f) => f,
        Err(msg) => return error(StatusCode::BAD_REQUEST, msg),
    };
    let tags = match parse_tag_pairs(&params.tag) {
        Ok(t) => t,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    // Parsing a large file is CPU work; keep it off the async workers.
    let parsed = tokio::task::spawn_blocking(move || match format {
        ImportFormat::Csv => parse_metrics_csv(source_id, &body, &tags),
        ImportFormat::Ndjson => parse_metrics_ndjson(source_id, &body, &tags, Utc::now()),
    })
    .await;
    let points = match parsed {
        Ok(Ok(p)) => p,
        Ok(Err(e)) => return row_error(e),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "import worker failed"),
    };
    match store_points(&state, points).await {
        Ok(n) => accepted(n),
        Err(r) => r,
    }
}

/// POST /api/v1/import/events — load an NDJSON file of events.
#[utoipa::path(
    post,
    path = "/api/v1/import/events",
    tag = "ingest",
    security(("ingest_key" = [])),
    request_body(content = String, content_type = "application/x-ndjson"),
    responses(
        (status = 202, description = "Events accepted"),
        (status = 400, description = "A line was invalid; nothing was stored"),
        (status = 401, description = "Missing or invalid ingest key")
    )
)]
pub async fn import_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let source_id = match ingest_source(&state, &headers).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let parsed = tokio::task::spawn_blocking(move || parse_events_ndjson(&body)).await;
    let events = match parsed {
        Ok(Ok(e)) => e,
        Ok(Err(e)) => return row_error(e),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "import worker failed"),
    };
    match store_events(&state, source_id, events).await {
        Ok(n) => accepted(n),
        Err(r) => r,
    }
}

// ---- Reads ----

#[derive(Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MetricParams {
    /// Preset window such as `24h`, `7d` or `30d` (default `24h`).
    pub range: Option<String>,
    /// Start: RFC 3339, epoch, or `YYYY-MM-DD`. Used with `to`.
    pub from: Option<String>,
    /// End: RFC 3339, epoch, or `YYYY-MM-DD`. Used with `from`.
    pub to: Option<String>,
    /// Bucket width: seconds (`60`) or `30s`, `5m`, `1h`, `1d`. Default: auto.
    pub bucket: Option<String>,
    /// `avg` (default), `sum`, `min`, `max` or `count`.
    pub agg: Option<String>,
    /// Tag key to split the result into one series per value.
    pub group_by: Option<String>,
    /// Repeatable `key:value` exact-match tag filter.
    #[serde(default)]
    pub tag: Vec<String>,
}

/// Resolve a metric time window. Accepts precise timestamps as well as the
/// date-only and preset forms the analytics endpoints use, plus hour presets.
pub fn metric_range(range: Option<&str>, from: Option<&str>, to: Option<&str>) -> TimeRange {
    if let (Some(f), Some(t)) = (from, to) {
        if let (Some(start), Some(end)) = (parse_timestamp_str(f), parse_timestamp_str(t)) {
            let (start, end) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            return TimeRange { start, end };
        }
        if let Some(r) = TimeRange::parse_dates(f, t) {
            return r;
        }
    }
    let label = range.unwrap_or("24h");
    if let Some(h) = label.strip_suffix('h').and_then(|n| n.parse::<i64>().ok()) {
        if (1..=24 * 366).contains(&h) {
            let end = Utc::now();
            return TimeRange {
                start: end - chrono::Duration::hours(h),
                end,
            };
        }
    }
    TimeRange::from_label(label)
}

/// `60`, `30s`, `5m`, `1h`, `1d` → seconds.
pub fn parse_bucket(s: &str) -> Option<u32> {
    let s = s.trim();
    let (num, mult) = match s.chars().last()? {
        's' => (&s[..s.len() - 1], 1),
        'm' => (&s[..s.len() - 1], 60),
        'h' => (&s[..s.len() - 1], 3_600),
        'd' => (&s[..s.len() - 1], 86_400),
        _ => (s, 1),
    };
    let n: u32 = num.parse().ok()?;
    let secs = n.checked_mul(mult)?;
    (secs >= 1).then_some(secs)
}

/// Most buckets one series request may return; keeps responses bounded.
const MAX_BUCKETS: i64 = 10_000;

/// GET /api/v1/sites/:site/metrics — metric names seen for a source.
#[utoipa::path(
    get,
    path = "/api/v1/sites/{site}/metrics",
    tag = "metrics",
    security(("read_key" = [])),
    params(("site" = String, Path, description = "Source ULID or domain"), MetricParams),
    responses(
        (status = 200, description = "Metric catalog"),
        (status = 403, description = "Out of scope"),
        (status = 404, description = "Unknown source")
    )
)]
pub async fn list_metrics(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path(site): Path<String>,
    FormQuery(params): FormQuery<MetricParams>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    let range = metric_range(
        params.range.as_deref().or(Some("30d")),
        params.from.as_deref(),
        params.to.as_deref(),
    );
    match state.backend.list_metrics(source_id, &range).await {
        Ok(list) => Json(serde_json::json!({ "metrics": list })).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// GET /api/v1/sites/:site/metrics/:name — bucketed series for one metric.
#[utoipa::path(
    get,
    path = "/api/v1/sites/{site}/metrics/{name}",
    tag = "metrics",
    security(("read_key" = [])),
    params(
        ("site" = String, Path, description = "Source ULID or domain"),
        ("name" = String, Path, description = "Metric name"),
        MetricParams
    ),
    responses(
        (status = 200, description = "Series"),
        (status = 400, description = "Bad parameter"),
        (status = 403, description = "Out of scope"),
        (status = 404, description = "Unknown source")
    )
)]
pub async fn metric_series(
    State(state): State<Arc<AppState>>,
    Extension(principal): Extension<Principal>,
    Path((site, name)): Path<(String, String)>,
    FormQuery(params): FormQuery<MetricParams>,
) -> Response {
    let source_id = match resolve_authorized_site(&state, &principal, &site).await {
        Ok(id) => id,
        Err(r) => return r,
    };
    if let Err(e) = stomatopod_core::domain::metric::validate_metric_name(&name) {
        return error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let range = metric_range(
        params.range.as_deref(),
        params.from.as_deref(),
        params.to.as_deref(),
    );
    let agg = match params.agg.as_deref() {
        None => MetricAgg::Avg,
        Some(a) => match MetricAgg::parse(a) {
            Some(a) => a,
            None => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "agg must be avg, sum, min, max or count",
                )
            }
        },
    };
    let bucket_secs = match params.bucket.as_deref() {
        None | Some("") | Some("auto") => MetricSeriesQuery::auto_bucket_secs(&range, 300),
        Some(b) => match parse_bucket(b) {
            Some(s) => s,
            None => {
                return error(
                    StatusCode::BAD_REQUEST,
                    "bucket must look like 60, 30s, 5m, 1h or 1d",
                )
            }
        },
    };
    let span = (range.end - range.start).num_seconds().max(1);
    if span / bucket_secs as i64 > MAX_BUCKETS {
        return error(
            StatusCode::BAD_REQUEST,
            format!("bucket too small for this range (more than {MAX_BUCKETS} buckets)"),
        );
    }
    let tag_filters = match parse_tag_pairs(&params.tag) {
        Ok(t) => t
            .into_iter()
            .map(|(key, value)| TagFilter { key, value })
            .collect(),
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let q = MetricSeriesQuery {
        source_id,
        name,
        range,
        bucket_secs,
        agg,
        group_by: params.group_by.filter(|g| !g.is_empty()),
        tag_filters,
    };
    match state.backend.query_metric_series(&q).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets() {
        assert_eq!(parse_bucket("60"), Some(60));
        assert_eq!(parse_bucket("30s"), Some(30));
        assert_eq!(parse_bucket("5m"), Some(300));
        assert_eq!(parse_bucket("1h"), Some(3_600));
        assert_eq!(parse_bucket("1d"), Some(86_400));
        assert_eq!(parse_bucket("0"), None);
        assert_eq!(parse_bucket("x"), None);
    }

    #[test]
    fn ranges() {
        let r = metric_range(
            None,
            Some("2026-12-01T00:00:00Z"),
            Some("2026-12-01T06:00:00Z"),
        );
        assert_eq!((r.end - r.start).num_hours(), 6);
        let r = metric_range(Some("6h"), None, None);
        assert_eq!((r.end - r.start).num_hours(), 6);
        let r = metric_range(None, Some("2026-12-01"), Some("2026-12-02"));
        assert_eq!((r.end - r.start).num_days(), 1);
    }
}
