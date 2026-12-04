use std::sync::Arc;

use axum::{
    extract::DefaultBodyLimit,
    middleware,
    routing::{get, post},
    Router,
};
use tower_http::{
    compression::CompressionLayer, decompression::RequestDecompressionLayer, trace::TraceLayer,
};

use crate::{
    middleware::{auth::require_api_auth, cors::ingest_cors, security_headers::security_headers},
    openapi,
    routes::{analytics, api, api_keys, auth, data, digest, insights, query, sites},
    state::AppState,
};

/// Largest accepted file-import body (256 MiB).
const IMPORT_BODY_LIMIT: usize = 256 * 1024 * 1024;
/// OTLP export bodies, after decompression.
const OTLP_BODY_LIMIT: usize = 32 * 1024 * 1024;

/// Builds the server router: the REST API, ingest, and auth. The console (the
/// dashboard at `/`) is merged on top of this by the appliance server
/// (`stomatopod-web`), which owns the catch-all fallback.
///
/// There is intentionally no public user-registration or org-creation route:
/// this is a single-owner appliance bootstrapped at first start.
pub fn build_router(state: Arc<AppState>) -> Router {
    // Public ingest routes (CORS-enabled)
    let ingest_routes = Router::new()
        .route("/api/v1/event", post(api::handle_ingest))
        .route("/tracker.js", get(api::tracker_js))
        .layer(ingest_cors());

    // Public routes. The dashboard itself (the console at `/`) is merged on
    // top by the appliance server (`stomatopod-web`) behind `require_auth`.
    // `/health` and `/ready` are unauthenticated probes for orchestrators.
    // `/robots.txt` and `/sitemap.xml` must be real public responses — if they
    // fall through to `require_auth` crawlers receive a login HTML bounce.
    let public_assets = Router::new()
        .route("/llms.txt", get(api::llms_txt))
        .route("/robots.txt", get(api::robots_txt))
        .route("/sitemap.xml", get(api::sitemap_xml))
        .route("/openapi.json", get(openapi::openapi_json))
        .route("/health", get(api::health))
        .route("/ready", get(api::ready));

    // Server-side custom event ingest. Bearer-auth'd inline via an ingest
    // API key (handler resolves the site from the key). No CORS - calls
    // come from backends, not browsers.
    let key_ingest_routes = Router::new()
        .route("/api/v1/ingest", post(api::handle_key_ingest))
        .route("/api/v1/events", post(data::post_events))
        .route("/api/v1/metrics", post(data::post_metrics))
        .merge(
            // File imports can be large: lift axum's 2 MB default body cap.
            Router::new()
                .route("/api/v1/import/metrics", post(data::import_metrics))
                .route("/api/v1/import/events", post(data::import_events))
                .layer(DefaultBodyLimit::max(IMPORT_BODY_LIMIT)),
        )
        .merge(
            // OpenTelemetry OTLP/HTTP. Exporters append `/v1/metrics` to a
            // base endpoint, so serve it at the root and under /api/v1/otlp.
            // Collectors gzip by default.
            Router::new()
                .route("/v1/metrics", post(data::post_otlp_metrics))
                .route("/api/v1/otlp/v1/metrics", post(data::post_otlp_metrics))
                .layer(DefaultBodyLimit::max(OTLP_BODY_LIMIT))
                .layer(RequestDecompressionLayer::new()),
        );

    // Analytics JSON API routes (bearer token or session auth)
    let analytics_routes = api_routes().layer(middleware::from_fn_with_state(
        state.clone(),
        require_api_auth,
    ));

    // Auth routes (no auth required)
    let auth_routes = Router::new()
        .route("/login", get(auth::login_page).post(auth::login_submit))
        .route("/logout", post(auth::logout));

    // OTLP over gRPC (HTTP/2). Outside the compression layer: gRPC
    // compresses per message and must not get a gzipped HTTP body.
    let grpc_routes = Router::new()
        .route(
            crate::routes::otlp_grpc::EXPORT_PATH,
            post(crate::routes::otlp_grpc::export),
        )
        .layer(DefaultBodyLimit::max(OTLP_BODY_LIMIT + 5));

    let compressed = Router::new()
        .merge(ingest_routes)
        .merge(key_ingest_routes)
        .merge(analytics_routes)
        .merge(auth_routes)
        .merge(public_assets)
        .layer(CompressionLayer::new());

    Router::new()
        .merge(compressed)
        .merge(grpc_routes)
        .layer(middleware::from_fn(security_headers))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// The authenticated JSON API (`/api/v1/...`) without its auth layer.
///
/// Every handler reads the caller's [`Principal`](crate::middleware::auth::Principal)
/// from a request extension, so this router must only be reached through
/// [`require_api_auth`] (as [`build_router`] does) or in-process by a caller
/// that has already authenticated the request and inserts the principal
/// itself, like the console.
pub fn api_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(
            "/api/v1/sites",
            get(analytics::list_sites).post(sites::create_site_api),
        )
        .route(
            "/api/v1/sites/{site}",
            axum::routing::patch(sites::patch_site_api),
        )
        // "Sources" is the general name for sites; same handlers.
        .route(
            "/api/v1/sources",
            get(analytics::list_sites).post(sites::create_site_api),
        )
        .route(
            "/api/v1/sources/{site}",
            axum::routing::patch(sites::patch_site_api),
        )
        .route("/api/v1/sites/{site}/metrics", get(data::list_metrics))
        .route(
            "/api/v1/sites/{site}/metrics/{name}",
            get(data::metric_series),
        )
        .route("/api/v1/sources/{site}/metrics", get(data::list_metrics))
        .route(
            "/api/v1/sources/{site}/metrics/{name}",
            get(data::metric_series),
        )
        .route("/api/v1/sites/{site}/sql", post(query::run_sql))
        .route("/api/v1/sources/{site}/sql", post(query::run_sql))
        .route("/api/v1/sites/{site}/queries", get(query::list_queries))
        .route("/api/v1/sources/{site}/queries", get(query::list_queries))
        .route(
            "/api/v1/sites/{site}/queries/{name}",
            get(query::get_query)
                .put(query::save_query)
                .delete(query::delete_query),
        )
        .route(
            "/api/v1/sources/{site}/queries/{name}",
            get(query::get_query)
                .put(query::save_query)
                .delete(query::delete_query),
        )
        .route(
            "/api/v1/sites/{site}/queries/{name}/run",
            post(query::run_query),
        )
        .route(
            "/api/v1/sources/{site}/queries/{name}/run",
            post(query::run_query),
        )
        .route("/api/v1/me", get(api::me))
        .route("/api/v1/me/password", post(api::change_password))
        .route("/api/v1/docs", get(api::docs_api))
        .route("/api/v1/sites/{site}/pageviews", get(analytics::pageviews))
        .route("/api/v1/sites/{site}/top-pages", get(analytics::top_pages))
        .route(
            "/api/v1/sites/{site}/top-referrers",
            get(analytics::top_referrers),
        )
        .route("/api/v1/sites/{site}/top-os", get(analytics::top_os))
        .route(
            "/api/v1/sites/{site}/top-regions",
            get(analytics::top_regions),
        )
        .route(
            "/api/v1/sites/{site}/top-countries",
            get(analytics::top_countries),
        )
        .route(
            "/api/v1/sites/{site}/top-browsers",
            get(analytics::top_browsers),
        )
        .route(
            "/api/v1/sites/{site}/top-devices",
            get(analytics::top_devices),
        )
        .route("/api/v1/sites/{site}/events", get(analytics::events))
        .route(
            "/api/v1/sites/{site}/top-entry-pages",
            get(analytics::top_entry_pages),
        )
        .route(
            "/api/v1/sites/{site}/top-exit-pages",
            get(analytics::top_exit_pages),
        )
        .route(
            "/api/v1/sites/{site}/export/events",
            get(analytics::export_events),
        )
        .route(
            "/api/v1/sites/{site}/export/sessions",
            get(analytics::export_sessions),
        )
        .route(
            "/api/v1/sites/{site}/analytics-alerts",
            get(analytics::list_analytics_alerts).post(analytics::create_analytics_alert),
        )
        .route(
            "/api/v1/sites/{site}/analytics-alerts/preview",
            post(analytics::preview_analytics_alert),
        )
        .route(
            "/api/v1/sites/{site}/analytics-alerts/{id}",
            axum::routing::patch(analytics::patch_analytics_alert)
                .delete(analytics::delete_analytics_alert),
        )
        .route("/api/v1/sites/{site}/campaigns", get(analytics::campaigns))
        .route("/api/v1/sites/{site}/utm", get(analytics::utm))
        .route(
            "/api/v1/sites/{site}/funnels",
            get(analytics::list_funnels).post(analytics::create_funnel),
        )
        .route(
            "/api/v1/sites/{site}/funnels/{funnel_id}",
            get(analytics::funnel_result).delete(analytics::delete_funnel),
        )
        // ---- API keys (CRUD): global + per-site ----
        .route(
            "/api/v1/keys",
            get(api_keys::list_keys_api).post(api_keys::create_key_api),
        )
        .route(
            "/api/v1/keys/{key_id}",
            axum::routing::delete(api_keys::delete_key_api),
        )
        .route(
            "/api/v1/sites/{site}/keys",
            get(api_keys::list_site_keys_api).post(api_keys::create_site_key_api),
        )
        .route(
            "/api/v1/sites/{site}/keys/{key_id}",
            axum::routing::delete(api_keys::delete_site_key_api),
        )
        // ---- Alert channels (CRUD) + test-fire ----
        .route(
            "/api/v1/sites/{site}/alert-channels",
            get(insights::list_channels_api).post(insights::create_channel_api),
        )
        .route(
            "/api/v1/sites/{site}/alert-channels/{id}",
            axum::routing::delete(insights::delete_channel_api),
        )
        .route(
            "/api/v1/sites/{site}/alert-channels/{id}/test",
            post(insights::test_channel_api),
        )
        // ---- Analytics digest subscription ----
        .route(
            "/api/v1/sites/{site}/digest-subscription",
            get(digest::get_subscription)
                .put(digest::put_subscription)
                .delete(digest::delete_subscription),
        )
        .route(
            "/api/v1/sites/{site}/digest-subscription/test",
            post(digest::send_test),
        )
}
