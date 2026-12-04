use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    body::Body,
    extract::connect_info::MockConnectInfo,
    http::{Request, StatusCode},
};
use chrono::Utc;
use dashmap::DashMap;
use http_body_util::BodyExt;
use tower::ServiceExt;
use ulid::Ulid;

use stomatopod_core::{
    config::{AuthConfig, Config, EmbeddedConfig},
    domain::{
        org::{Organization, Plan, User, UserRole},
        site::Site,
    },
    traits::{MetaStore, StorageBackend},
};
use stomatopod_ingest::{batch::run_batcher, geo::GeoLookup};
use stomatopod_store::embedded::EmbeddedBackend;
use stomatopod_web::{middleware::auth::sign_session, router::build_router, state::AppState};

// ---- Test harness ----

/// Test digest transport: records every message without outbound HTTP.
#[derive(Clone, Default)]
struct CapturingNotifier {
    sent: Arc<std::sync::Mutex<Vec<stomatopod_web::digest::DigestMessage>>>,
}

#[async_trait::async_trait]
impl stomatopod_web::digest::DigestNotifier for CapturingNotifier {
    async fn send(
        &self,
        _channels: &[stomatopod_core::domain::alert_channel::AlertChannel],
        msg: stomatopod_web::digest::DigestMessage,
    ) -> Result<(), String> {
        self.sent.lock().unwrap().push(msg);
        Ok(())
    }
}

/// How the test harness drains (or holds) the ingest channel.
enum IngestDrain {
    /// Background [`run_batcher`] task.
    #[allow(dead_code)]
    Batcher(tokio::task::JoinHandle<()>),
    /// Keep the receiver alive without reading (fills up for back-pressure).
    #[allow(dead_code)]
    Hold(tokio::sync::mpsc::Receiver<stomatopod_core::domain::event::Event>),
    /// Receiver already dropped (channel closed → 503).
    Closed,
}

struct TestCtx {
    state: Arc<AppState>,
    backend: Arc<EmbeddedBackend>,
    digest_sink: CapturingNotifier,
    secret: String,
    /// Keeps the ingest path alive (or intentionally closed) for the test.
    _ingest_drain: IngestDrain,
    _dir: tempfile::TempDir,
}

async fn setup() -> TestCtx {
    // Default flush is slow; most tests only care about HTTP status codes.
    setup_with_flush(100, 3600).await
}

/// Fast parquet + batcher cadence for tests that assert data lands in queries.
async fn setup_for_data() -> TestCtx {
    setup_with_flush(1, 1).await
}

/// Like [`setup`] but with a tunable Parquet flush cadence so data-path
/// tests can ingest events and have them land on disk within the test.
/// Always spawns [`run_batcher`] so HTTP ingest reaches the store.
async fn setup_with_flush(flush_rows: usize, flush_interval_s: u64) -> TestCtx {
    setup_ingest(flush_rows, flush_interval_s, 256, IngestMode::Batcher).await
}

enum IngestMode {
    /// Drain via [`run_batcher`].
    Batcher,
    /// Leave events in the channel (no consumer).
    Hold,
    /// Drop the receiver immediately so `try_send` sees a closed channel.
    Closed,
}

async fn setup_ingest(
    flush_rows: usize,
    flush_interval_s: u64,
    channel_size: usize,
    mode: IngestMode,
) -> TestCtx {
    let dir = tempfile::tempdir().unwrap();
    let cfg = EmbeddedConfig {
        data_dir: dir.path().to_path_buf(),
        wal_fsync_interval_ms: 0,
        parquet_flush_rows: flush_rows,
        parquet_flush_interval_s: flush_interval_s,
        allow_ephemeral: true,
        ..Default::default()
    };
    let backend = Arc::new(EmbeddedBackend::open(&cfg).await.unwrap());

    let secret = "test-secret-key".to_string();
    let config = Arc::new(Config {
        auth: AuthConfig {
            secret_key: secret.clone(),
            session_ttl_s: 86400,
            ..AuthConfig::default()
        },
        ..Config::default()
    });

    let (ingest_tx, ingest_rx) = tokio::sync::mpsc::channel(channel_size);
    let ingest_drain = match mode {
        IngestMode::Batcher => {
            let batcher_backend: Arc<dyn StorageBackend> = backend.clone();
            IngestDrain::Batcher(tokio::spawn(async move {
                run_batcher(ingest_rx, batcher_backend, 1, 20).await;
            }))
        }
        IngestMode::Hold => IngestDrain::Hold(ingest_rx),
        IngestMode::Closed => {
            drop(ingest_rx);
            IngestDrain::Closed
        }
    };

    let digest_sink = CapturingNotifier::default();

    let state = Arc::new(AppState {
        backend: backend.clone(),
        meta: backend.clone(),
        config,
        tracker_hash: "testhash".into(),
        ingest_tx,
        site_cache: Arc::new(DashMap::new()),
        api_key_cache: Arc::new(DashMap::new()),
        geo: Arc::new(GeoLookup::new(None)),
        digest_notifier: Arc::new(digest_sink.clone()),
        login_failures: Arc::new(DashMap::new()),
    });

    TestCtx {
        state,
        backend,
        digest_sink,
        secret,
        _ingest_drain: ingest_drain,
        _dir: dir,
    }
}

/// Build a fresh test app from the shared state. Each call returns an owned service.
fn make_app(
    state: Arc<AppState>,
) -> impl tower::Service<
    Request<Body>,
    Response = axum::response::Response,
    Error = std::convert::Infallible,
> {
    build_router(state).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234))))
}

async fn body_bytes(resp: axum::response::Response) -> bytes::Bytes {
    resp.into_body().collect().await.unwrap().to_bytes()
}

fn make_org() -> Organization {
    Organization {
        id: Ulid::new(),
        name: "Test Org".into(),
        slug: format!("org-{}", Ulid::new()),
        plan: Plan::SelfHosted,
        created_at: Utc::now(),
    }
}

fn make_site(org_id: Ulid) -> Site {
    make_site_with_domain(org_id, "test.example.com")
}

fn make_site_with_domain(org_id: Ulid, domain: &str) -> Site {
    Site {
        kind: stomatopod_core::domain::site::SourceKind::Web,
        id: Ulid::new(),
        org_id,
        domain: domain.into(),
        name: format!("Site {domain}"),
        timezone: "UTC".into(),
        public_key: format!("pk-{}", Ulid::new()),
        created_at: Utc::now(),
        is_active: true,
    }
}

// ---- Tracker JS ----

#[tokio::test]
async fn tracker_js_served_with_correct_content_type() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/tracker.js")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("javascript"),
        "expected JavaScript content-type"
    );
}

#[tokio::test]
async fn tracker_js_has_cache_headers() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/tracker.js")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    let cache_control = resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        cache_control.contains("max-age"),
        "expected cache-control with max-age"
    );
}

#[tokio::test]
async fn tracker_js_body_contains_function() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/tracker.js")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    let bytes = body_bytes(resp).await;
    let body = std::str::from_utf8(&bytes).unwrap();
    assert!(
        body.contains("function"),
        "tracker should contain JS functions"
    );
    assert!(
        body.contains("pageview"),
        "tracker should send pageview events"
    );
}

/// Source-level contracts for regressions that previously shipped:
/// scroll/replaceState spam, missing load pageview (wrong endpoint), etc.
#[tokio::test]
async fn tracker_js_has_pageview_and_endpoint_guards() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/tracker.js")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();

    // Initial pageview path exists (not SPA-only).
    assert!(
        body.contains("trackInitial") || body.contains("visibilityState"),
        "tracker should fire an initial pageview (possibly deferred on prerender)"
    );

    // Path+query dedupe so hash-only replaceState (scroll-spy) does not spam.
    assert!(
        body.contains("pathname") && body.contains("search"),
        "tracker should key pageviews on pathname+search to ignore hash-only updates"
    );
    assert!(
        body.contains("lastPath"),
        "tracker should remember the last counted path for dedupe"
    );

    // Prefer data-api; otherwise derive from script.src origin (not page origin).
    assert!(
        body.contains("data-api") && body.contains("script.src"),
        "tracker should read data-api and fall back to script.src origin"
    );
    assert!(
        body.contains("/api/v1/event"),
        "default ingest path must be /api/v1/event"
    );

    // SPA hooks still present.
    assert!(body.contains("pushState"), "must hook history.pushState");
    assert!(
        body.contains("replaceState"),
        "must hook history.replaceState"
    );
    assert!(body.contains("popstate"), "must listen for popstate");

    // Double-include and pre-load queue.
    assert!(
        body.contains(".l") || body.contains("stomatopod.l"),
        "must guard against double initialization"
    );
    assert!(
        body.contains("Array.isArray"),
        "must drain a pre-load stomatopod.push queue"
    );
}

// ---- Ingest endpoint ----

#[tokio::test]
async fn ingest_unknown_site_key_returns_401() {
    let ctx = setup().await;
    let payload = serde_json::json!({
        "k": "nonexistent-key",
        "n": "pageview",
        "u": "https://example.com/"
    });

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ingest_known_site_key_returns_204() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let payload = serde_json::json!({
        "k": site.public_key,
        "n": "pageview",
        "u": "https://example.com/",
        "w": 1920,
        "h": 1080
    });

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("content-type", "application/json")
        .header(
            "user-agent",
            "Mozilla/5.0 (X11; Linux x86_64) Chrome/120.0.0.0",
        )
        .body(Body::from(payload.to_string()))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn ingest_bot_user_agent_returns_no_content() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let payload = serde_json::json!({
        "k": site.public_key,
        "n": "pageview",
        "u": "https://example.com/"
    });

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("content-type", "application/json")
        .header(
            "user-agent",
            "Googlebot/2.1 (+http://www.google.com/bot.html)",
        )
        .body(Body::from(payload.to_string()))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// ---- Alert webhook sink ----

#[tokio::test]
async fn webhook_alert_delivered_to_mock_sink() {
    use std::sync::Mutex;
    use stomatopod_core::domain::{
        alert_channel::{AlertChannel, AlertChannelKind},
        incident::{Incident, IncidentTrigger},
    };
    use stomatopod_web::alerts::sinks::{AlertSink, WebhookSink};

    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    // Spin up a tiny receiver that captures the POST body.
    let received: Arc<Mutex<Option<serde_json::Value>>> = Arc::new(Mutex::new(None));
    let captured = received.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |axum::Json(v): axum::Json<serde_json::Value>| {
            let captured = captured.clone();
            async move {
                *captured.lock().unwrap() = Some(v);
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let channel = AlertChannel {
        id: Ulid::new(),
        site_id: site.id,
        kind: AlertChannelKind::Webhook,
        url: format!("http://{}/hook", addr),
        secret: Some("topsecret".into()),
        created_at: Utc::now(),
        last_error_at: None,
    };

    let incident = Incident {
        id: Ulid::new(),
        site_id: site.id,
        source: "analytics".into(),
        trigger: IncidentTrigger::AnalyticsAlert {
            summary: None,
            alert_type: "traffic_spike".into(),
            value: 200.0,
            threshold: 100.0,
        },
        opened_at: Utc::now(),
    };

    let sink = WebhookSink::new(reqwest::Client::new());
    // Loopback destinations are rejected by SSRF hardening before the HTTP call.
    let err = sink
        .dispatch(&channel, &incident)
        .await
        .expect_err("loopback webhook must be blocked");
    assert!(
        err.to_string().contains("not publicly routable")
            || err.to_string().contains("not allowed"),
        "unexpected error: {err}"
    );
    assert!(
        received.lock().unwrap().is_none(),
        "SSRF block must prevent delivery"
    );
    // Payload shape is still covered by unit tests on incident_payload.
    let _ = incident;
}

#[tokio::test]
async fn ingest_malformed_json_returns_client_error() {
    let ctx = setup().await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("content-type", "application/json")
        .body(Body::from("not json at all"))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert!(
        resp.status().is_client_error(),
        "malformed JSON should return 4xx, got {}",
        resp.status()
    );
}

// ---- Analytics API auth ----

#[tokio::test]
async fn api_sites_requires_auth() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/api/v1/sites")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_sites_accepts_valid_bearer_token() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();

    let user_id = Ulid::new().to_string();
    let token = sign_session(&ctx.secret, &user_id, 3600);

    let req = Request::builder()
        .uri("/api/v1/sites")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let bytes = body_bytes(resp).await;
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        json.get("sites").is_some(),
        "response should have 'sites' key"
    );
}

#[tokio::test]
async fn api_sites_rejects_tampered_token() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/api/v1/sites")
        .header(
            "authorization",
            "Bearer fakeuserid.0000000000000000000000000000000000",
        )
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn api_site_not_found_returns_404() {
    let ctx = setup().await;
    let user_id = Ulid::new().to_string();
    let token = sign_session(&ctx.secret, &user_id, 3600);

    let req = Request::builder()
        .uri("/api/v1/sites/nonexistent.example.com/pageviews")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn api_pageviews_resolves_known_site() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let user_id = Ulid::new().to_string();
    let token = sign_session(&ctx.secret, &user_id, 3600);

    let req = Request::builder()
        .uri(format!("/api/v1/sites/{}/pageviews", site.domain))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    // Auth passed and site resolved — not 401 and not 404.
    assert_ne!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_ne!(resp.status(), StatusCode::NOT_FOUND);
}

// ---- Tier-1 analytics endpoints: filters, custom range, comparison, OS/region ----

/// Create an org + site and mint a session token authorized to read it.
async fn site_and_token(ctx: &TestCtx) -> (Site, String) {
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);
    (site, token)
}

/// GET an authorized analytics URL and return (status, parsed-json).
async fn get_json(state: Arc<AppState>, uri: &str, token: &str) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(state).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = body_bytes(resp).await;
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn api_top_os_and_regions_routes_return_rows() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    for dim in ["top-os", "top-regions"] {
        let (status, json) = get_json(
            ctx.state.clone(),
            &format!("/api/v1/sites/{}/{dim}", site.id),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dim} should resolve");
        assert!(
            json.get("rows").map(|r| r.is_array()).unwrap_or(false),
            "{dim} response should carry a rows array, got {json}"
        );
    }
}

#[tokio::test]
async fn api_top_pages_json_includes_optional_spark() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    // Without spark=1, JSON is the plain TopList shape (no spark field required).
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/top-pages?range=7d", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = json["rows"].as_array().expect("rows array");
    assert!(rows.is_empty() || rows[0].get("value").is_some());

    // With spark=1, response still succeeds (empty site has no spark series).
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/top-pages?range=7d&spark=1", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = json["rows"].as_array().expect("rows array");
    assert!(rows.is_empty() || rows[0].get("value").is_some());
}

#[tokio::test]
async fn api_utm_dimension_route_returns_rows() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/utm?range=30d&dimension=source&limit=20",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "utm route should resolve: {json}");
    assert!(
        json.get("rows").map(|r| r.is_array()).unwrap_or(false),
        "utm response should carry a rows array, got {json}"
    );

    let (status, _) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/utm?range=30d", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "dimension is required");
}

#[tokio::test]
async fn api_funnel_delete_removes_definition() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let create_body = serde_json::json!({
        "name": "Signup",
        "steps": [
            {"name": "Landing", "event_name": "pageview", "filters": []},
            {"name": "Signup", "event_name": "signup", "filters": []}
        ]
    });
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/sites/{}/funnels", site.id))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(create_body.to_string()))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(&body_bytes(resp).await).expect("create body");
    let funnel_id = created["id"].as_str().expect("funnel id");

    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/api/v1/sites/{}/funnels/{funnel_id}", site.id))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/funnels", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let funnels = json["funnels"].as_array().expect("funnels array");
    assert!(
        funnels.iter().all(|f| f["id"].as_str() != Some(funnel_id)),
        "deleted funnel should not appear in list: {json}"
    );
}

#[tokio::test]
async fn api_pageviews_compare_attaches_comparison_block() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/pageviews?range=7d&compare=1", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        json.get("comparison").is_some(),
        "compare=1 must attach a comparison block, got {json}"
    );
    // Without compare, no comparison block.
    let (_, plain) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/pageviews?range=7d", site.id),
        &token,
    )
    .await;
    assert!(plain.get("comparison").is_none());
}

#[tokio::test]
async fn api_pageviews_accepts_custom_from_to_range() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/pageviews?from=2025-01-01&to=2025-01-31",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("buckets").is_some(), "expected a pageviews result");
}

#[tokio::test]
async fn api_top_pages_accepts_and_tolerates_filters() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    // A well-formed, repeated filter parses without error.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/top-pages?filter=browser:eq:Chrome&filter=country:eq:US",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("rows").is_some());

    // A malformed filter is dropped rather than 400-ing the request.
    let (status, _) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/top-pages?filter=not-a-valid-filter",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn api_events_accepts_custom_range() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let (status, _) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/events?from=2025-01-01&to=2025-02-01",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

// ---- Auth routes ----

#[tokio::test]
async fn login_page_returns_html() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/login")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let bytes = body_bytes(resp).await;
    let body = std::str::from_utf8(&bytes).unwrap();
    assert!(
        body.contains("Sign in"),
        "login page should contain sign-in form"
    );
    assert!(
        body.contains(r#"name="email""#),
        "login page should have email field"
    );
    assert!(
        body.contains(r#"name="password""#),
        "login page should have password field"
    );
}

#[tokio::test]
async fn login_with_bad_credentials_shows_error() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();

    let hash = hash_password("hunter2");
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "user@example.com".into(),
        password_hash: hash,
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();

    let body = "email=user%40example.com&password=wrongpassword";
    let req = Request::builder()
        .method("POST")
        .uri("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let bytes = body_bytes(resp).await;
    let html = std::str::from_utf8(&bytes).unwrap();
    assert!(
        html.contains("Invalid credentials"),
        "should show error message for bad password"
    );
}

#[tokio::test]
async fn login_with_correct_credentials_redirects() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();

    let password = "correcthorsebatterystaple";
    let hash = hash_password(password);
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "admin@example.com".into(),
        password_hash: hash,
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();

    let body = "email=admin%40example.com&password=correcthorsebatterystaple";
    let req = Request::builder()
        .method("POST")
        .uri("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let location = resp
        .headers()
        .get("location")
        .and_then(|v: &axum::http::HeaderValue| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(
        location, "/",
        "successful login should redirect to the dashboard root"
    );
}

#[tokio::test]
async fn login_with_unknown_email_shows_error() {
    let ctx = setup().await;

    let body = "email=ghost%40example.com&password=anything";
    let req = Request::builder()
        .method("POST")
        .uri("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let bytes = body_bytes(resp).await;
    let html = std::str::from_utf8(&bytes).unwrap();
    assert!(html.contains("Invalid credentials"));
}

#[tokio::test]
async fn logout_clears_cookie_and_redirects_to_login() {
    let ctx = setup().await;
    let req = Request::builder()
        .method("POST")
        .uri("/logout")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let location = resp
        .headers()
        .get("location")
        .and_then(|v: &axum::http::HeaderValue| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(location, "/login");

    let set_cookie = resp
        .headers()
        .get("set-cookie")
        .and_then(|v: &axum::http::HeaderValue| v.to_str().ok())
        .unwrap_or("");
    assert!(
        set_cookie.contains("Max-Age=0"),
        "logout should expire the session cookie"
    );
}

// ---- Dashboard requires auth ----

#[tokio::test]
async fn unauthenticated_api_rejects_without_token() {
    // Console pages are guarded outside `build_router` (see `server::app`).
    // The JSON API requires a bearer token (or session) via `require_api_auth`.
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/api/v1/sites")
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// ---- Helpers ----

fn hash_password(password: &str) -> String {
    use argon2::{
        password_hash::{rand_core::OsRng, PasswordHasher, SaltString},
        Argon2,
    };
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .unwrap()
        .to_string()
}

// ---- API keys ----

#[tokio::test]
async fn ingest_key_accepts_valid_bearer() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_ingest(org.id, site.id, "backend".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {plaintext}"))
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"name":"signup","properties":{"plan":"pro"}}"#,
        ))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn ingest_rejects_missing_and_unknown_keys() {
    let ctx = setup().await;

    // No Authorization header.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"signup"}"#))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Unknown key.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", "Bearer sk_live_deadbeef")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"signup"}"#))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ingest_rejects_read_scope_key() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_read(org.id, Some(site.id), "agent".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {plaintext}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"signup"}"#))
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn read_key_authorizes_analytics_query() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_read(org.id, None, "agent".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let req = Request::builder()
        .uri(format!("/api/v1/sites/{}/events", site.id))
        .header("authorization", format!("Bearer {plaintext}"))
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn read_key_cross_org_is_forbidden() {
    let ctx = setup().await;
    // Site lives in org A.
    let org_a = make_org();
    ctx.backend.meta.create_org(&org_a).await.unwrap();
    let site = make_site(org_a.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    // Read key belongs to a different org B.
    let org_b = make_org();
    ctx.backend.meta.create_org(&org_b).await.unwrap();
    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_read(org_b.id, None, "intruder".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let req = Request::builder()
        .uri(format!("/api/v1/sites/{}/events", site.id))
        .header("authorization", format!("Bearer {plaintext}"))
        .body(Body::empty())
        .unwrap();

    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

/// Site-bound read keys must not run another site's funnel — even when the
/// path `{site}` is one they are allowed to query. `GET .../funnels/:id`
/// used to load the funnel by id alone and return its step names.
#[tokio::test]
async fn funnel_result_rejects_funnel_from_another_site() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site_a = make_site_with_domain(org.id, "a.example.com");
    let site_b = make_site_with_domain(org.id, "b.example.com");
    ctx.backend.meta.create_site(&site_a).await.unwrap();
    ctx.backend.meta.create_site(&site_b).await.unwrap();

    let session = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);
    let create_body = serde_json::json!({
        "name": "Secret B funnel",
        "steps": [
            {"name": "Checkout secret", "event_name": "pageview", "filters": []},
            {"name": "Paid secret", "event_name": "purchase", "filters": []}
        ]
    });
    let (status, created) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/funnels", site_b.id),
        &session,
        Some(create_body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let funnel_id = created["id"].as_str().expect("funnel id");

    let (key, plaintext) = stomatopod_core::domain::api_key::ApiKey::new_read(
        org.id,
        Some(site_a.id),
        "site-a-only".into(),
    );
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    // Path is the in-scope site; funnel id belongs to the sibling site.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/funnels/{funnel_id}", site_a.id),
        &plaintext,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "got {json}");
    let body = json.to_string();
    assert!(
        !body.contains("Checkout secret") && !body.contains("Paid secret"),
        "must not leak the other site's funnel step names: {json}"
    );

    // Direct access to the sibling site is forbidden for a site-bound key.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/funnels/{funnel_id}", site_b.id),
        &plaintext,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "got {json}");
}

#[tokio::test]
async fn read_key_rejects_unknown_key() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/api/v1/sites")
        .header("authorization", "Bearer rk_deadbeefdeadbeef")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn read_key_cannot_create_analytics_alert() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_read(org.id, None, "agent".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/analytics-alerts", site.id),
        &plaintext,
        Some(serde_json::json!({
            "type": "traffic_spike",
            "threshold": 100.0,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "got {json}");
}

#[tokio::test]
async fn expired_session_bearer_is_rejected() {
    let ctx = setup().await;
    // Craft a correctly signed but already-expired token.
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .saturating_sub(60);
    let user_id = Ulid::new().to_string();
    let payload = format!("{user_id}.{exp}");
    let key = blake3::derive_key("stomatopod session signing key v1", ctx.secret.as_bytes());
    let mac = blake3::keyed_hash(&key, payload.as_bytes());
    let token = format!("{payload}.{}", hex::encode(&mac.as_bytes()[..16]));

    let req = Request::builder()
        .uri("/api/v1/sites")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

fn header_str<'a>(resp: &'a axum::response::Response, name: &str) -> Option<&'a str> {
    resp.headers().get(name).and_then(|v| v.to_str().ok())
}

/// Appliance security headers that must survive adding `X-Robots-Tag`.
fn assert_security_headers(resp: &axum::response::Response) {
    assert_eq!(header_str(resp, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header_str(resp, "x-frame-options"), Some("DENY"));
    assert!(
        resp.headers().get("content-security-policy").is_some(),
        "CSP header missing"
    );
    assert_eq!(
        header_str(resp, "referrer-policy"),
        Some("strict-origin-when-cross-origin")
    );
    assert_eq!(
        header_str(resp, "permissions-policy"),
        Some("camera=(), microphone=(), geolocation=()")
    );
}

fn assert_noindex(resp: &axum::response::Response) {
    assert_eq!(
        header_str(resp, "x-robots-tag"),
        Some("noindex, nofollow"),
        "expected X-Robots-Tag: noindex, nofollow"
    );
}

#[tokio::test]
async fn responses_include_security_headers() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/tracker.js")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_security_headers(&resp);
    assert_noindex(&resp);
}

// ---- Appliance crawler controls (private dashboard host) ----

#[tokio::test]
async fn robots_txt_is_public_and_disallows_all() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/robots.txt")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        header_str(&resp, "content-type")
            .unwrap_or("")
            .starts_with("text/plain"),
        "robots.txt must be text/plain, got {:?}",
        header_str(&resp, "content-type")
    );
    assert!(
        resp.headers().get("location").is_none(),
        "robots.txt must not redirect (got Location: {:?})",
        header_str(&resp, "location")
    );
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert_eq!(body, "User-agent: *\nDisallow: /\n");
    assert!(
        !body.to_ascii_lowercase().contains("sitemap"),
        "appliance robots.txt must not name a sitemap: {body:?}"
    );
}

#[tokio::test]
async fn sitemap_xml_is_not_found_and_does_not_redirect() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/sitemap.xml")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status() == StatusCode::GONE,
        "sitemap.xml must be 404 or 410, got {}",
        resp.status()
    );
    assert_ne!(
        header_str(&resp, "location"),
        Some("/login"),
        "sitemap.xml must not bounce to /login"
    );
}

#[tokio::test]
async fn login_page_is_noindex_and_keeps_security_headers() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/login")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        header_str(&resp, "content-type")
            .unwrap_or("")
            .contains("text/html"),
        "login must be text/html, got {:?}",
        header_str(&resp, "content-type")
    );
    assert_noindex(&resp);
    assert_security_headers(&resp);

    let html = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert!(
        html.contains(r#"<meta name="robots" content="noindex, nofollow""#),
        "login HTML should include robots meta"
    );
}

#[tokio::test]
async fn login_error_rerender_is_noindex() {
    let ctx = setup().await;
    let body = "email=ghost%40example.com&password=anything";
    let req = Request::builder()
        .method("POST")
        .uri("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_noindex(&resp);
    assert_security_headers(&resp);
}

#[tokio::test]
async fn logout_redirect_is_noindex() {
    let ctx = setup().await;
    let req = Request::builder()
        .method("POST")
        .uri("/logout")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_str(&resp, "location"), Some("/login"));
    assert_noindex(&resp);
    assert_security_headers(&resp);
}

/// This test binary's console assets, bundled once per process.
fn console_assets() -> stomatopod_app::AssetBundle {
    static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        stomatopod_app::bundle_assets(&exe, dir.path()).unwrap();
        dir
    });
    stomatopod_app::AssetBundle::load_dir(dir.path()).unwrap()
}

/// The server's whole app, as `launch.rs` builds it: the REST router plus
/// the console behind `require_auth` + `security_headers`.
fn make_full_app(
    state: Arc<AppState>,
) -> impl tower::Service<
    Request<Body>,
    Response = axum::response::Response,
    Error = std::convert::Infallible,
> {
    stomatopod_web::server::app(state, console_assets())
        .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 1234))))
}

#[tokio::test]
async fn unauthenticated_app_path_redirects_with_robots_tag() {
    let ctx = setup().await;
    let req = Request::builder().uri("/").body(Body::empty()).unwrap();
    let resp = make_full_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert!(
        resp.status() == StatusCode::SEE_OTHER || resp.status() == StatusCode::FOUND,
        "unauthenticated / must redirect, got {}",
        resp.status()
    );
    assert_eq!(header_str(&resp, "location"), Some("/login"));
    assert_noindex(&resp);
    assert_security_headers(&resp);
}

#[tokio::test]
async fn crawler_files_stay_public_when_merged_with_console() {
    // Production is `build_router` merged with the auth-gated console.
    // `/robots.txt` and `/sitemap.xml` must still be real public responses.
    let ctx = setup().await;

    let req = Request::builder()
        .uri("/robots.txt")
        .body(Body::empty())
        .unwrap();
    let resp = make_full_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get("location").is_none());
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert_eq!(body, "User-agent: *\nDisallow: /\n");

    let req = Request::builder()
        .uri("/sitemap.xml")
        .body(Body::empty())
        .unwrap();
    let resp = make_full_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert!(resp.status() == StatusCode::NOT_FOUND || resp.status() == StatusCode::GONE);
    assert_ne!(header_str(&resp, "location"), Some("/login"));
}

// ---- Docs / OpenAPI ----

#[tokio::test]
async fn health_and_ready_are_public() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&body_bytes(resp).await).expect("health json");
    assert_eq!(body["status"], "ok");

    let req = Request::builder()
        .uri("/ready")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&body_bytes(resp).await).expect("ready json");
    assert_eq!(body["status"], "ready");
}

#[tokio::test]
async fn change_password_requires_session_and_correct_current() {
    use stomatopod_web::middleware::auth::sign_session_bound;

    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let password = "correcthorsebatterystaple";
    let hash = hash_password(password);
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "owner@example.com".into(),
        password_hash: hash.clone(),
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();
    let token = sign_session_bound(&ctx.secret, &user.id.to_string(), 3600, &hash);

    let body = serde_json::json!({
        "current_password": "wrong-password",
        "new_password": "brandnewpassword99"
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/me/password")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let body = serde_json::json!({
        "current_password": password,
        "new_password": "brandnewpassword99"
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/me/password")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let updated = ctx
        .backend
        .meta
        .get_user(user.id)
        .await
        .unwrap()
        .expect("user");
    assert_ne!(updated.password_hash, user.password_hash);

    // Old password-bound token must be rejected after rotation.
    let req = Request::builder()
        .uri("/api/v1/me")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "password change should invalidate prior sessions"
    );

    // A token bound to the new hash still works.
    let new_token = sign_session_bound(
        &ctx.secret,
        &user.id.to_string(),
        3600,
        &updated.password_hash,
    );
    let req = Request::builder()
        .uri("/api/v1/me")
        .header("authorization", format!("Bearer {new_token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

/// Repro: password rotation invalidates dashboard cookies (`require_auth`),
/// but `/login` used to treat a still-MAC-valid cookie as logged in and
/// 303 to `/`. The next hop 303s back to `/login` — lockout until the
/// operator clears the cookie by hand.
#[tokio::test]
async fn login_page_shows_form_when_session_password_no_longer_matches() {
    use stomatopod_web::middleware::auth::{sign_session_bound, SESSION_COOKIE};

    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let password = "correcthorsebatterystaple";
    let hash = hash_password(password);
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "stale-session@example.com".into(),
        password_hash: hash.clone(),
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();
    let token = sign_session_bound(&ctx.secret, &user.id.to_string(), 3600, &hash);

    // A live bound cookie still skips the login form.
    let req = Request::builder()
        .uri("/login")
        .header("cookie", format!("{SESSION_COOKIE}={token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers().get("location").and_then(|v| v.to_str().ok()),
        Some("/")
    );

    // Rotate the stored hash the same way POST /api/v1/me/password does.
    let new_hash = hash_password("brandnewpassword99");
    ctx.backend
        .meta
        .update_user_password(user.id, &new_hash)
        .await
        .unwrap();

    let req = Request::builder()
        .uri("/login")
        .header("cookie", format!("{SESSION_COOKIE}={token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "stale password-bound cookie must not redirect away from /login"
    );
    let html = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert!(
        html.contains("Sign in") && html.contains(r#"name="password""#),
        "expected login form after password rotation, got: {html}"
    );
}

#[tokio::test]
async fn openapi_json_is_public_and_lists_core_paths() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/openapi.json")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("json"));
    let body: serde_json::Value =
        serde_json::from_slice(&body_bytes(resp).await).expect("openapi json");
    assert_eq!(body["openapi"].as_str().unwrap_or(""), "3.1.0");
    let paths = body["paths"].as_object().expect("paths object");
    assert!(paths.contains_key("/api/v1/event"));
    assert!(paths.contains_key("/api/v1/ingest"));
    assert!(paths.contains_key("/api/v1/metrics"));
    assert!(paths.contains_key("/api/v1/import/metrics"));
    assert!(paths.contains_key("/api/v1/sites/{site}/metrics/{name}"));
    assert!(paths.contains_key("/api/v1/sources/{site}/sql"));
    assert!(paths.contains_key("/v1/metrics"));
    assert!(paths.contains_key("/api/v1/sources/{site}/queries/{name}/run"));
    assert!(paths.contains_key("/api/v1/sites"));
    assert!(paths.contains_key("/api/v1/sites/{site}/pageviews"));
    assert!(paths.contains_key("/openapi.json"));
    assert!(body["components"]["securitySchemes"]
        .as_object()
        .map(|s| s.contains_key("read_key") && s.contains_key("ingest_key"))
        .unwrap_or(false));
}

#[tokio::test]
async fn llms_txt_is_public_markdown() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/llms.txt")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("markdown"));
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert!(body.contains("Stomatopod Documentation"));
    assert!(body.contains("/api/v1/ingest"));
}

/// Install snippet needs data-site + absolute tracker.js src; data-api is
/// optional (derived from script origin when omitted).
#[tokio::test]
async fn llms_txt_install_snippet_includes_data_site() {
    let ctx = setup().await;
    let req = Request::builder()
        .uri("/llms.txt")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();

    assert!(
        body.contains("data-site="),
        "docs install snippet must include data-site"
    );
    assert!(
        body.contains("src=\"https://your-host/tracker.js\"")
            || body.contains("src='https://your-host/tracker.js'"),
        "docs should show an absolute tracker.js src in the install example"
    );
    assert!(
        body.contains("/tracker.js"),
        "docs should reference /tracker.js"
    );
    // Default example should not force data-api; document override separately.
    let install_example = body
        .split("```html")
        .nth(1)
        .and_then(|s| s.split("```").next())
        .unwrap_or("");
    assert!(
        !install_example.contains("data-api"),
        "default install example should omit data-api (derived from script src)"
    );
}

#[tokio::test]
async fn api_docs_json_includes_heading_ids_for_ui_deep_links() {
    let ctx = setup().await;
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);
    let req = Request::builder()
        .uri("/api/v1/docs")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    let html = json["html"].as_str().unwrap_or("");
    let toc = json["toc"].as_array().cloned().unwrap_or_default();
    assert!(!html.is_empty(), "docs html should be non-empty");
    assert!(!toc.is_empty(), "docs toc should list sections");

    for slug in ["installing-the-browser-tracker", "emitting-custom-events"] {
        assert!(
            html.contains(&format!("id=\"{slug}\"")),
            "docs HTML missing id={slug}"
        );
        assert!(
            toc.iter().any(|t| t["slug"].as_str() == Some(slug)),
            "docs TOC missing slug={slug}"
        );
    }
}

#[tokio::test]
async fn api_sites_list_includes_timezone() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let mut site = make_site(org.id);
    site.timezone = "America/New_York".into();
    ctx.backend.meta.create_site(&site).await.unwrap();

    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);
    let req = Request::builder()
        .uri("/api/v1/sites")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    let sites = json["sites"].as_array().unwrap();
    let found = sites.iter().find(|s| s["id"] == site.id.to_string());
    let found = found.expect("site present in list");
    assert_eq!(found["timezone"], "America/New_York");
}

#[tokio::test]
async fn api_patch_site_timezone_validates_iana() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    let bad = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sites/{}", site.id))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"timezone":"NotAZone"}"#))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(bad).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let good = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sites/{}", site.id))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"timezone":"Europe/Berlin"}"#))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(good).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    assert_eq!(json["timezone"], "Europe/Berlin");
}

// ---- Tier-2 analytics endpoints ----

/// Send an authorized request with an optional JSON body; return (status, json).
async fn send_json(
    state: Arc<AppState>,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let req = match body {
        Some(b) => builder
            .header("content-type", "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => {
            builder = builder.header("content-type", "application/json");
            builder.body(Body::empty()).unwrap()
        }
    };
    let resp = make_app(state).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = body_bytes(resp).await;
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn entry_exit_routes_resolve() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    for path in ["top-entry-pages", "top-exit-pages"] {
        let (status, json) = get_json(
            ctx.state.clone(),
            &format!("/api/v1/sites/{}/{path}", site.id),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{path} should resolve");
        assert!(json.get("rows").is_some(), "{path} carries rows");
    }
}

#[tokio::test]
async fn top_pages_csv_export_sets_attachment_header() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let req = Request::builder()
        .uri(format!("/api/v1/sites/{}/top-pages?format=csv", site.id))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("csv"));
    assert!(resp
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("top-pages.csv"));
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert!(body.starts_with("value,pageviews,sessions,pct"));
}

#[tokio::test]
async fn export_endpoints_serve_csv_and_json() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    // JSON shape.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/export/sessions", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("rows").is_some());

    // CSV header row for events export.
    let req = Request::builder()
        .uri(format!(
            "/api/v1/sites/{}/export/events?format=csv",
            site.id
        ))
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert!(body.starts_with("id,name,kind,timestamp"));
}

#[tokio::test]
async fn create_site_seeds_default_analytics_alerts() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let user = stomatopod_core::domain::org::User {
        id: Ulid::new(),
        org_id: org.id,
        email: format!("owner-{}@example.com", Ulid::new()),
        password_hash: "x".into(),
        role: stomatopod_core::domain::org::UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();
    let token = sign_session(&ctx.secret, &user.id.to_string(), 3600);

    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/sites",
        &token,
        Some(serde_json::json!({
            "domain": "seeded-alerts.example",
            "name": "Seeded Alerts",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "got {json}");
    let site_id = json["id"].as_str().unwrap();

    let (_, list) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{site_id}/analytics-alerts"),
        &token,
    )
    .await;
    let alerts = list["alerts"].as_array().unwrap();
    assert_eq!(
        alerts.len(),
        3,
        "expected starter spike/drop/referrer rules"
    );
    let kinds: std::collections::HashSet<_> =
        alerts.iter().filter_map(|a| a["kind"].as_str()).collect();
    assert!(kinds.contains("traffic_spike"));
    assert!(kinds.contains("traffic_drop"));
    assert!(kinds.contains("new_referrer_spike"));
}

#[tokio::test]
async fn analytics_alert_requires_channel_then_round_trips() {
    use stomatopod_core::domain::alert_channel::{AlertChannel, AlertChannelKind};

    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    // Without any notification destination, creation is rejected.
    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/analytics-alerts", site.id),
        &token,
        Some(serde_json::json!({
            "type": "traffic_spike",
            "threshold": 200.0,
            "window_minutes": 60,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "got {json}");

    // Register a channel, then creation succeeds without a channel_id body field.
    let channel = AlertChannel {
        id: Ulid::new(),
        site_id: site.id,
        kind: AlertChannelKind::Webhook,
        url: "http://example.invalid/hook".into(),
        secret: None,
        created_at: Utc::now(),
        last_error_at: None,
    };
    ctx.backend
        .meta
        .create_alert_channel(&channel)
        .await
        .unwrap();

    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/analytics-alerts", site.id),
        &token,
        Some(serde_json::json!({
            "type": "traffic_spike",
            "threshold": 200.0,
            "window_minutes": 60,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "got {json}");
    let alert_id = json["id"].as_str().unwrap().to_string();

    // List, disable, delete. create_site seeds three starter rules, so the
    // manual create is a fourth row.
    let (_, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/analytics-alerts", site.id),
        &token,
    )
    .await;
    assert_eq!(json["alerts"].as_array().unwrap().len(), 4);

    let (status, _) = send_json(
        ctx.state.clone(),
        "PATCH",
        &format!("/api/v1/sites/{}/analytics-alerts/{alert_id}", site.id),
        &token,
        Some(serde_json::json!({"enabled": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let disabled = ctx
        .backend
        .meta
        .get_analytics_alert(Ulid::from_string(&alert_id).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert!(!disabled.enabled);

    let (status, _) = send_json(
        ctx.state.clone(),
        "DELETE",
        &format!("/api/v1/sites/{}/analytics-alerts/{alert_id}", site.id),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[test]
fn analytics_alert_decide_logic() {
    use stomatopod_core::domain::analytics_alert::AnalyticsAlertKind::*;
    use stomatopod_web::alerts::decide;

    // Spike fires when current is >threshold% above baseline.
    assert!(decide(TrafficSpike, 50.0, 200.0, 100.0).is_some());
    assert!(decide(TrafficSpike, 50.0, 120.0, 100.0).is_none());
    // No baseline (new site) → never fires.
    assert!(decide(TrafficSpike, 50.0, 200.0, 0.0).is_none());
    // Drop fires when current is far below baseline.
    assert!(decide(TrafficDrop, 50.0, 30.0, 100.0).is_some());
    assert!(decide(TrafficDrop, 50.0, 80.0, 100.0).is_none());
    // Referrer spike: share above threshold percent.
    assert!(decide(NewReferrerSpike, 40.0, 55.0, 0.0).is_some());
    assert!(decide(NewReferrerSpike, 40.0, 12.0, 0.0).is_none());
}

#[tokio::test]
async fn analytics_alert_fires_records_and_respects_cooldown() {
    use std::sync::Mutex;
    use stomatopod_core::domain::{
        alert_channel::{AlertChannel, AlertChannelKind},
        analytics_alert::{AnalyticsAlert, AnalyticsAlertConfig, AnalyticsAlertKind},
    };
    use stomatopod_web::alerts::{
        process_alert,
        sinks::{SlackSink, TelegramSink, WebhookSink},
    };

    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    // Capture webhook deliveries.
    let received: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let counter = received.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move || {
            let counter = counter.clone();
            async move {
                *counter.lock().unwrap() += 1;
                StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let channel = AlertChannel {
        id: Ulid::new(),
        site_id: site.id,
        kind: AlertChannelKind::Webhook,
        url: format!("http://{addr}/hook"),
        secret: None,
        created_at: Utc::now(),
        last_error_at: None,
    };
    ctx.backend
        .meta
        .create_alert_channel(&channel)
        .await
        .unwrap();

    // A new-referrer-spike alert with a negative threshold fires when
    // the top referrer share is 0 (empty site), exercising the full
    // fire + dispatch path without needing seeded traffic.
    let alert = AnalyticsAlert {
        id: Ulid::new(),
        site_id: site.id,
        kind: AnalyticsAlertKind::NewReferrerSpike,
        config: AnalyticsAlertConfig {
            threshold: -1.0,
            window_minutes: 60,
            ..Default::default()
        },
        enabled: true,
        created_at: Utc::now(),
    };
    ctx.backend
        .meta
        .create_analytics_alert(&alert)
        .await
        .unwrap();

    let backend: Arc<dyn stomatopod_core::traits::StorageBackend> = ctx.backend.clone();
    let meta: Arc<dyn stomatopod_core::traits::MetaStore> = ctx.backend.clone();
    let client = reqwest::Client::new();
    let webhook = WebhookSink::new(client.clone());
    let slack = SlackSink::new(client.clone());
    let telegram = TelegramSink::new(client);
    let now = Utc::now();

    // First evaluation fires + records. Loopback destinations are blocked by
    // SSRF checks, so delivery itself must not succeed - we only assert the
    // fire was recorded and cooldown engages.
    let fired = process_alert(&alert, &backend, &meta, &webhook, &slack, &telegram, now).await;
    assert!(fired, "negative-threshold referrer alert should fire");
    let last = ctx
        .backend
        .meta
        .last_analytics_alert_fire(alert.id)
        .await
        .unwrap();
    assert!(last.is_some(), "fire should be recorded");

    // Give any accidental dispatch a moment; loopback must stay undelivered.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        *received.lock().unwrap(),
        0,
        "loopback webhook must be blocked by SSRF checks"
    );

    // Second evaluation within the hour is suppressed by cooldown.
    let again = process_alert(&alert, &backend, &meta, &webhook, &slack, &telegram, now).await;
    assert!(!again, "cooldown should suppress a re-fire within the hour");
}

// ---- Tier-3 analytics endpoints: campaigns ----

#[tokio::test]
async fn api_campaigns_returns_utm_breakdowns() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/campaigns", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for dim in [
        "utm_source",
        "utm_medium",
        "utm_campaign",
        "utm_term",
        "utm_content",
    ] {
        assert!(
            json.get(dim).and_then(|d| d.get("rows")).is_some(),
            "campaigns response should include {dim}.rows, got {json}"
        );
    }
}

// ============================================================================
// Analytics digest (channel delivery)
// ============================================================================

/// Create org + persisted user + site, returning the site and a session
/// token whose principal resolves to that real user (so digest endpoints
/// can identify the current user).
async fn site_user_and_token(ctx: &TestCtx) -> (Site, stomatopod_core::domain::org::User) {
    use stomatopod_core::domain::org::{User, UserRole};
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: format!("user-{}@example.com", Ulid::new()),
        password_hash: "x".into(),
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();
    (site, user)
}

async fn add_test_channel(ctx: &TestCtx, site_id: Ulid) {
    use stomatopod_core::domain::alert_channel::{AlertChannel, AlertChannelKind};
    let ch = AlertChannel {
        id: Ulid::new(),
        site_id,
        kind: AlertChannelKind::Webhook,
        url: "https://example.com/hooks/digest".into(),
        secret: None,
        created_at: Utc::now(),
        last_error_at: None,
    };
    ctx.backend.meta.create_alert_channel(&ch).await.unwrap();
}

#[tokio::test]
async fn digest_subscription_crud_and_test_send() {
    let ctx = setup().await;
    let (site, user) = site_user_and_token(&ctx).await;
    let token = sign_session(&ctx.secret, &user.id.to_string(), 3600);

    // No subscription initially.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/digest-subscription", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json["subscription"].is_null());

    // Bad frequency rejected.
    let (status, _) = send_json(
        ctx.state.clone(),
        "PUT",
        &format!("/api/v1/sites/{}/digest-subscription", site.id),
        &token,
        Some(serde_json::json!({"frequency": "hourly"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Create.
    let (status, json) = send_json(
        ctx.state.clone(),
        "PUT",
        &format!("/api/v1/sites/{}/digest-subscription", site.id),
        &token,
        Some(serde_json::json!({"frequency": "weekly"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create sub, got {json}");
    assert_eq!(json["frequency"], "weekly");

    // Test-send without a channel fails.
    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/digest-subscription/test", site.id),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("notification destination"),
        "expected channel-required error, got {json}"
    );

    // With a channel, test-send delivers one digest message.
    add_test_channel(&ctx, site.id).await;
    let (status, _) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/digest-subscription/test", site.id),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sent = ctx.digest_sink.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "one digest captured");
    assert_eq!(sent[0].site_id, site.id);
    assert!(sent[0].subject.contains(&site.domain));
    assert!(sent[0].text.contains("Dashboard:"));

    // Delete unsubscribes.
    let (status, _) = send_json(
        ctx.state.clone(),
        "DELETE",
        &format!("/api/v1/sites/{}/digest-subscription", site.id),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/digest-subscription", site.id),
        &token,
    )
    .await;
    assert!(json["subscription"].is_null());
}

#[tokio::test]
async fn digest_scheduler_dispatches_weekly_to_subscribers() {
    use stomatopod_core::{
        domain::digest::{DigestFrequency, DigestSubscription},
        traits::{MetaStore, StorageBackend},
    };
    let ctx = setup().await;
    let (site, user) = site_user_and_token(&ctx).await;
    add_test_channel(&ctx, site.id).await;

    let sub = DigestSubscription {
        id: Ulid::new(),
        user_id: user.id,
        site_id: site.id,
        frequency: DigestFrequency::Weekly,
        enabled: true,
        bounce_count: 0,
        created_at: Utc::now(),
    };
    ctx.backend
        .meta
        .upsert_digest_subscription(&sub)
        .await
        .unwrap();

    let sink = CapturingNotifier::default();
    let meta: Arc<dyn MetaStore> = ctx.backend.clone();
    let backend: Arc<dyn StorageBackend> = ctx.backend.clone();
    let notifier: Arc<dyn stomatopod_web::digest::DigestNotifier> = Arc::new(sink.clone());

    // Weekly cadence reaches the weekly subscriber.
    let n = stomatopod_web::digest::dispatch_cadence(
        &meta,
        &backend,
        &notifier,
        "http://localhost:8080",
        DigestFrequency::Weekly,
    )
    .await;
    assert_eq!(n, 1, "one weekly digest dispatched");
    let sent = sink.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].site_id, site.id);
    assert!(sent[0].subject.contains(&site.domain));

    // Monthly cadence skips a weekly-only subscriber.
    let n = stomatopod_web::digest::dispatch_cadence(
        &meta,
        &backend,
        &notifier,
        "http://localhost:8080",
        DigestFrequency::Monthly,
    )
    .await;
    assert_eq!(n, 0, "monthly cadence skips weekly-only subscriber");
}

#[tokio::test]
async fn digest_scheduler_skips_site_without_channels() {
    use stomatopod_core::{
        domain::digest::{DigestFrequency, DigestSubscription},
        traits::{MetaStore, StorageBackend},
    };
    let ctx = setup().await;
    let (site, user) = site_user_and_token(&ctx).await;

    let sub = DigestSubscription {
        id: Ulid::new(),
        user_id: user.id,
        site_id: site.id,
        frequency: DigestFrequency::Weekly,
        enabled: true,
        bounce_count: 0,
        created_at: Utc::now(),
    };
    ctx.backend
        .meta
        .upsert_digest_subscription(&sub)
        .await
        .unwrap();

    // Production-like notifier that requires channels.
    let notifier: Arc<dyn stomatopod_web::digest::DigestNotifier> =
        Arc::new(stomatopod_web::digest::ChannelNotifier);
    let meta: Arc<dyn MetaStore> = ctx.backend.clone();
    let backend: Arc<dyn StorageBackend> = ctx.backend.clone();
    let n = stomatopod_web::digest::dispatch_cadence(
        &meta,
        &backend,
        &notifier,
        "http://localhost:8080",
        DigestFrequency::Weekly,
    )
    .await;
    assert_eq!(n, 0, "no channels => no successful dispatch");
}

// ============================================================================
// P0 integration coverage: full data plane, funnels with data, API key HTTP
// CRUD, login rate limit, ingest CORS.
// ============================================================================

const CHROME_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

async fn post_browser_event(
    state: Arc<AppState>,
    site_key: &str,
    name: &str,
    url: &str,
) -> StatusCode {
    let payload = serde_json::json!({
        "k": site_key,
        "n": name,
        "u": url,
        "w": 1920,
        "h": 1080,
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("content-type", "application/json")
        .header("user-agent", CHROME_UA)
        .body(Body::from(payload.to_string()))
        .unwrap();
    make_app(state).oneshot(req).await.unwrap().status()
}

/// Poll pageviews until `total_pageviews >= want` or timeout.
async fn wait_for_pageviews(
    state: Arc<AppState>,
    site_id: Ulid,
    token: &str,
    want: u64,
) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let mut last = serde_json::Value::Null;
    while tokio::time::Instant::now() < deadline {
        let (status, json) = get_json(
            state.clone(),
            &format!("/api/v1/sites/{site_id}/pageviews?range=7d"),
            token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "pageviews poll failed: {json}");
        last = json;
        let got = last["total_pageviews"].as_u64().unwrap_or(0);
        if got >= want {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {want} pageviews; last={last}");
}

// ---- P0.1: ingest → batcher → parquet → analytics ----

#[tokio::test]
async fn ingest_round_trip_pageviews_and_top_pages() {
    let ctx = setup_for_data().await;
    let (site, token) = site_and_token(&ctx).await;

    for path in ["/home", "/home", "/pricing"] {
        let status = post_browser_event(
            ctx.state.clone(),
            &site.public_key,
            "pageview",
            &format!("https://{domain}{path}", domain = site.domain),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "ingest {path}");
    }

    let pv = wait_for_pageviews(ctx.state.clone(), site.id, &token, 3).await;
    assert_eq!(pv["total_pageviews"].as_u64().unwrap(), 3);
    assert!(
        pv["total_sessions"].as_u64().unwrap() >= 1,
        "sessions should be derived: {pv}"
    );

    let (status, top) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/top-pages?range=7d", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rows = top["rows"].as_array().expect("rows");
    let total: u64 = rows
        .iter()
        .map(|r| r["pageviews"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(
        total, 3,
        "top-pages should sum to ingested pageviews: {top}"
    );
    // Top-pages `value` is the full URL as stored on the event.
    let home_url = format!("https://{}/home", site.domain);
    let home = rows
        .iter()
        .find(|r| r["value"].as_str() == Some(home_url.as_str()));
    assert!(home.is_some(), "expected {home_url} in top pages: {top}");
    assert_eq!(home.unwrap()["pageviews"].as_u64().unwrap(), 2);
}

#[tokio::test]
async fn ingest_bot_user_agent_does_not_create_pageviews() {
    let ctx = setup_for_data().await;
    let (site, token) = site_and_token(&ctx).await;

    // Real browser event first so we know the pipeline works.
    assert_eq!(
        post_browser_event(
            ctx.state.clone(),
            &site.public_key,
            "pageview",
            "https://test.example.com/ok",
        )
        .await,
        StatusCode::NO_CONTENT
    );
    wait_for_pageviews(ctx.state.clone(), site.id, &token, 1).await;

    // Bot: 204 (silent drop) and counts stay at 1.
    let payload = serde_json::json!({
        "k": site.public_key,
        "n": "pageview",
        "u": "https://test.example.com/bot",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("content-type", "application/json")
        .header(
            "user-agent",
            "Googlebot/2.1 (+http://www.google.com/bot.html)",
        )
        .body(Body::from(payload.to_string()))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    tokio::time::sleep(Duration::from_millis(500)).await;
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/pageviews?range=7d", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json["total_pageviews"].as_u64().unwrap(),
        1,
        "bot traffic must not land in analytics: {json}"
    );
}

#[tokio::test]
async fn ingest_utm_url_shows_up_in_utm_breakdown() {
    let ctx = setup_for_data().await;
    let (site, token) = site_and_token(&ctx).await;

    assert_eq!(
        post_browser_event(
            ctx.state.clone(),
            &site.public_key,
            "pageview",
            "https://test.example.com/lp?utm_source=newsletter&utm_medium=email&utm_campaign=spring",
        )
        .await,
        StatusCode::NO_CONTENT
    );
    wait_for_pageviews(ctx.state.clone(), site.id, &token, 1).await;

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/utm?range=7d&dimension=source&limit=20",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let rows = json["rows"].as_array().expect("rows");
    assert!(
        rows.iter()
            .any(|r| r["value"].as_str() == Some("newsletter")),
        "utm_source=newsletter should appear: {json}"
    );
}

#[tokio::test]
async fn key_ingest_custom_event_appears_in_events_api() {
    let ctx = setup_for_data().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_ingest(org.id, site.id, "backend".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {plaintext}"))
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"name":"signup","properties":{"plan":"pro"},"session_id":"user-42"}"#,
        ))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let (status, json) = get_json(
            ctx.state.clone(),
            &format!("/api/v1/sites/{}/events?range=7d", site.id),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let rows = json["rows"].as_array().cloned().unwrap_or_default();
        // Custom-events breakdown uses TopList rows (`value` = event name).
        if rows.iter().any(|r| r["value"].as_str() == Some("signup")) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for signup event; last={json}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ---- P0.2: funnel evaluation with real events ----

#[tokio::test]
async fn funnel_result_reports_step_conversion_from_ingested_events() {
    let ctx = setup_for_data().await;
    let (site, token) = site_and_token(&ctx).await;

    // Three sessions hit pageview; two of them also fire signup.
    for (i, also_signup) in [(0, true), (1, true), (2, false)] {
        // Distinct sessions: cookieless session = hash(site, ip, ua, day).
        // Vary UA slightly so each loop is its own session.
        let ua = format!("{CHROME_UA} Session/{i}");
        let pv = serde_json::json!({
            "k": site.public_key,
            "n": "pageview",
            "u": format!("https://{}/start", site.domain),
        });
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/event")
            .header("content-type", "application/json")
            .header("user-agent", &ua)
            .body(Body::from(pv.to_string()))
            .unwrap();
        assert_eq!(
            make_app(ctx.state.clone())
                .oneshot(req)
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        if also_signup {
            let su = serde_json::json!({
                "k": site.public_key,
                "n": "signup",
                "u": format!("https://{}/thanks", site.domain),
            });
            let req = Request::builder()
                .method("POST")
                .uri("/api/v1/event")
                .header("content-type", "application/json")
                .header("user-agent", &ua)
                .body(Body::from(su.to_string()))
                .unwrap();
            assert_eq!(
                make_app(ctx.state.clone())
                    .oneshot(req)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NO_CONTENT
            );
        }
    }

    wait_for_pageviews(ctx.state.clone(), site.id, &token, 3).await;

    let create_body = serde_json::json!({
        "name": "Signup",
        "steps": [
            {"name": "Landing", "event_name": "pageview", "filters": []},
            {"name": "Signed up", "event_name": "signup", "filters": []}
        ]
    });
    let (status, created) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/funnels", site.id),
        &token,
        Some(create_body),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let funnel_id = created["id"].as_str().expect("funnel id");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let result = loop {
        let (status, json) = get_json(
            ctx.state.clone(),
            &format!("/api/v1/sites/{}/funnels/{funnel_id}?range=7d", site.id),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let steps = json["steps"].as_array().cloned().unwrap_or_default();
        if steps.len() == 2 {
            let s0 = steps[0]["sessions"].as_u64().unwrap_or(0);
            let s1 = steps[1]["sessions"].as_u64().unwrap_or(0);
            if s0 >= 3 && s1 >= 2 {
                break json;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for funnel counts; last={json}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    let steps = result["steps"].as_array().unwrap();
    assert_eq!(steps[0]["name"].as_str().unwrap(), "Landing");
    assert_eq!(steps[0]["sessions"].as_u64().unwrap(), 3);
    assert!((steps[0]["conversion_rate"].as_f64().unwrap() - 1.0).abs() < f64::EPSILON);
    assert_eq!(steps[1]["name"].as_str().unwrap(), "Signed up");
    assert_eq!(steps[1]["sessions"].as_u64().unwrap(), 2);
    let cr = steps[1]["conversion_rate"].as_f64().unwrap();
    assert!((cr - (2.0 / 3.0)).abs() < 0.01, "conversion_rate={cr}");
}

// ---- P0.4: API key HTTP CRUD + cache eviction ----

#[tokio::test]
async fn api_keys_http_crud_and_cache_eviction() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    // Mint an ingest key via HTTP.
    let (status, created) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/keys",
        &token,
        Some(serde_json::json!({
            "name": "prod-ingest",
            "scope": "ingest",
            "site_id": site.id.to_string(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let key_id = created["id"].as_str().expect("id").to_string();
    let secret = created["secret"].as_str().expect("secret once").to_string();
    assert!(
        secret.starts_with("sk_live_"),
        "ingest key prefix: {secret}"
    );
    assert_eq!(created["scope"].as_str().unwrap(), "ingest");

    // Ingest key without site_id is rejected.
    let (status, err) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/keys",
        &token,
        Some(serde_json::json!({
            "name": "bad",
            "scope": "ingest",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");

    // List includes the key (no secret).
    let (status, listed) = get_json(ctx.state.clone(), "/api/v1/keys", &token).await;
    assert_eq!(status, StatusCode::OK);
    let keys = listed["keys"].as_array().expect("keys");
    assert!(
        keys.iter()
            .any(|k| k["id"].as_str() == Some(key_id.as_str())),
        "minted key should appear: {listed}"
    );
    assert!(
        keys.iter().all(|k| k.get("secret").is_none()),
        "list must never echo secrets"
    );

    // Key works for server ingest.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {secret}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"ping"}"#))
        .unwrap();
    assert_eq!(
        make_app(ctx.state.clone())
            .oneshot(req)
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );

    // Populate the api_key_cache with a second successful call.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {secret}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"ping2"}"#))
        .unwrap();
    assert_eq!(
        make_app(ctx.state.clone())
            .oneshot(req)
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );

    // Revoke via HTTP.
    let (status, _) = send_json(
        ctx.state.clone(),
        "DELETE",
        &format!("/api/v1/keys/{key_id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Cache must be evicted: key no longer authorizes.
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {secret}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"after-revoke"}"#))
        .unwrap();
    assert_eq!(
        make_app(ctx.state.clone())
            .oneshot(req)
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED,
        "revoked key must fail even if previously cached"
    );

    // Read key cannot mint keys (dashboard-only).
    let (read_key, read_plain) =
        stomatopod_core::domain::api_key::ApiKey::new_read(org.id, None, "agent".into());
    ctx.backend.meta.create_api_key(&read_key).await.unwrap();
    let (status, _) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/keys",
        &read_plain,
        Some(serde_json::json!({
            "name": "nope",
            "scope": "read",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Site-scoped mint works.
    let (status, site_key) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sites/{}/keys", site.id),
        &token,
        Some(serde_json::json!({
            "name": "site-read",
            "scope": "read",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{site_key}");
    assert!(site_key["secret"].as_str().unwrap_or("").starts_with("rk_"));
}

// ---- P0.5: login rate limiting ----

#[tokio::test]
async fn login_rate_limited_after_repeated_failures() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let password = "correct-password-12";
    let hash = hash_password(password);
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "ratelimit@example.com".into(),
        password_hash: hash,
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();

    // 10 failures fill the window (LOGIN_MAX_FAILURES).
    for i in 0..10 {
        let body = "email=ratelimit%40example.com&password=wrong-password";
        let req = Request::builder()
            .method("POST")
            .uri("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "failure {i}");
        let html = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
        assert!(
            html.contains("Invalid credentials"),
            "attempt {i} should be invalid credentials, not rate limit yet"
        );
    }

    // 11th attempt (even with the correct password) is blocked.
    let body = "email=ratelimit%40example.com&password=correct-password-12";
    let req = Request::builder()
        .method("POST")
        .uri("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let html = String::from_utf8(body_bytes(resp).await.to_vec()).unwrap();
    assert!(
        html.contains("Too many login attempts"),
        "expected rate-limit message, got: {html}"
    );
}

// ---- P0.6: ingest CORS ----

#[tokio::test]
async fn ingest_cors_preflight_and_post_reflect_origin() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let origin = "https://customer-site.example";

    // Preflight
    let req = Request::builder()
        .method("OPTIONS")
        .uri("/api/v1/event")
        .header("origin", origin)
        .header("access-control-request-method", "POST")
        .header("access-control-request-headers", "content-type")
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert!(
        resp.status() == StatusCode::OK
            || resp.status() == StatusCode::NO_CONTENT
            || resp.status() == StatusCode::ACCEPTED,
        "preflight status: {}",
        resp.status()
    );
    let acao = resp
        .headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(acao, origin, "must mirror Origin for credentialed beacons");
    let acac = resp
        .headers()
        .get("access-control-allow-credentials")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(acac, "true");

    // Actual POST carries the same CORS headers.
    let payload = serde_json::json!({
        "k": site.public_key,
        "n": "pageview",
        "u": "https://customer-site.example/",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/event")
        .header("origin", origin)
        .header("content-type", "application/json")
        .header("user-agent", CHROME_UA)
        .body(Body::from(payload.to_string()))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let acao = resp
        .headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(acao, origin);
    let acac = resp
        .headers()
        .get("access-control-allow-credentials")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(acac, "true");
}

#[tokio::test]
async fn tracker_js_cors_allows_cross_origin_get() {
    let ctx = setup().await;
    let origin = "https://blog.example";
    let req = Request::builder()
        .method("GET")
        .uri("/tracker.js")
        .header("origin", origin)
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let acao = resp
        .headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(acao, origin, "tracker.js is loaded cross-origin");
}

// ============================================================================
// P1 integration coverage: alert channels, ingest edges, site lifecycle,
// cookie auth, password validation, analytics with data, bootstrap.
// ============================================================================

// ---- P1.7 / helpers: seed a few browser pageviews for dimension tests ----

async fn seed_browser_pageviews(ctx: &TestCtx, site: &Site, n: usize) {
    for i in 0..n {
        let status = post_browser_event(
            ctx.state.clone(),
            &site.public_key,
            "pageview",
            &format!("https://{}/p{i}", site.domain),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "seed pageview {i}");
    }
}

// ---- P1: alert channels over HTTP ----

#[tokio::test]
async fn alert_channels_http_ssrf_and_validation() {
    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;
    let base = format!("/api/v1/sites/{}/alert-channels", site.id);

    // Empty destination.
    let (status, err) = send_json(
        ctx.state.clone(),
        "POST",
        &base,
        &token,
        Some(serde_json::json!({"kind": "webhook", "url": "  "})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");

    // Loopback blocked at the API boundary.
    for url in [
        "http://127.0.0.1/hook",
        "http://localhost/hook",
        "http://169.254.169.254/latest/meta-data",
        "http://10.0.0.1/internal",
    ] {
        let (status, err) = send_json(
            ctx.state.clone(),
            "POST",
            &base,
            &token,
            Some(serde_json::json!({"kind": "webhook", "url": url})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "url={url} err={err}");
        let msg = err["error"].as_str().unwrap_or("");
        assert!(
            msg.contains("invalid destination") || msg.contains("not"),
            "ssrf message for {url}: {err}"
        );
    }

    // Slack uses the same SSRF path.
    let (status, err) = send_json(
        ctx.state.clone(),
        "POST",
        &base,
        &token,
        Some(serde_json::json!({
            "kind": "slack",
            "url": "http://127.0.0.1/services/T/B/X"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");

    // Telegram requires a bot token; chat id skips SSRF.
    let (status, err) = send_json(
        ctx.state.clone(),
        "POST",
        &base,
        &token,
        Some(serde_json::json!({
            "kind": "telegram",
            "url": "-1001234567890"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert!(
        err["error"].as_str().unwrap_or("").contains("bot token"),
        "{err}"
    );

    // Public HTTPS webhook is accepted.
    let (status, created) = send_json(
        ctx.state.clone(),
        "POST",
        &base,
        &token,
        Some(serde_json::json!({
            "kind": "webhook",
            "url": "https://example.com/hooks/stomatopod",
            "secret": "signing-secret"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["kind"], "webhook");
    assert!(created.get("secret").is_none(), "secret must not leak");
    let channel_id = created["id"].as_str().expect("id").to_string();

    // Telegram with token is accepted (chat id is not an HTTP URL).
    let (status, tg) = send_json(
        ctx.state.clone(),
        "POST",
        &base,
        &token,
        Some(serde_json::json!({
            "kind": "telegram",
            "url": "-1001234567890",
            "secret": "123456:ABC-DEF"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{tg}");

    // List returns both; no secrets.
    let (status, listed) = get_json(ctx.state.clone(), &base, &token).await;
    assert_eq!(status, StatusCode::OK);
    let channels = listed["channels"].as_array().expect("channels");
    assert!(channels.len() >= 2, "{listed}");
    assert!(channels.iter().all(|c| c.get("secret").is_none()));

    // Delete webhook channel.
    let (status, _) = send_json(
        ctx.state.clone(),
        "DELETE",
        &format!("{base}/{channel_id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Read API key cannot manage channels.
    let org = ctx.backend.meta.list_orgs().await.unwrap()[0].clone();
    let (read_key, read_plain) =
        stomatopod_core::domain::api_key::ApiKey::new_read(org.id, None, "agent".into());
    ctx.backend.meta.create_api_key(&read_key).await.unwrap();
    let (status, _) = send_json(
        ctx.state.clone(),
        "POST",
        &base,
        &read_plain,
        Some(serde_json::json!({
            "kind": "webhook",
            "url": "https://example.com/hooks/nope"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn alert_channel_test_fire_reports_ssrf_failure() {
    use stomatopod_core::domain::alert_channel::{AlertChannel, AlertChannelKind};

    let ctx = setup().await;
    let (site, token) = site_and_token(&ctx).await;

    // Insert a loopback channel via meta (bypasses create-time SSRF) so
    // test-fire exercises dispatch + error reporting.
    let channel = AlertChannel {
        id: Ulid::new(),
        site_id: site.id,
        kind: AlertChannelKind::Webhook,
        url: "http://127.0.0.1:9/hook".into(),
        secret: None,
        created_at: Utc::now(),
        last_error_at: None,
    };
    ctx.backend
        .meta
        .create_alert_channel(&channel)
        .await
        .unwrap();

    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!(
            "/api/v1/sites/{}/alert-channels/{}/test",
            site.id, channel.id
        ),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["result"], "fail", "{json}");
    let err = json["error"].as_str().unwrap_or("");
    assert!(
        err.contains("not publicly routable")
            || err.contains("not allowed")
            || err.contains("loopback")
            || err.contains("resolve"),
        "expected SSRF-ish error, got {json}"
    );
}

// ---- P1: ingest back-pressure and error edges ----

#[tokio::test]
async fn ingest_returns_429_when_channel_is_full() {
    // Capacity 1, no consumer: first event fills the channel, second is Full.
    let ctx = setup_ingest(100, 3600, 1, IngestMode::Hold).await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let status = post_browser_event(
        ctx.state.clone(),
        &site.public_key,
        "pageview",
        "https://test.example.com/1",
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "first event fills channel");

    let status = post_browser_event(
        ctx.state.clone(),
        &site.public_key,
        "pageview",
        "https://test.example.com/2",
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "full channel must surface as 429"
    );
}

#[tokio::test]
async fn ingest_returns_503_when_channel_is_closed() {
    let ctx = setup_ingest(100, 3600, 1, IngestMode::Closed).await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();

    let status = post_browser_event(
        ctx.state.clone(),
        &site.public_key,
        "pageview",
        "https://test.example.com/",
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn key_ingest_rejects_empty_event_name() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_ingest(org.id, site.id, "backend".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/ingest")
        .header("authorization", format!("Bearer {plaintext}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":""}"#))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ---- P1: site resolution, deactivate + cache, create validation ----

#[tokio::test]
async fn analytics_resolves_site_by_domain() {
    let ctx = setup_for_data().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site_with_domain(org.id, "by-domain.example.com");
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    seed_browser_pageviews(&ctx, &site, 2).await;
    wait_for_pageviews(ctx.state.clone(), site.id, &token, 2).await;

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/pageviews?range=7d", site.domain),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["total_pageviews"].as_u64().unwrap(), 2);
}

#[tokio::test]
async fn deactivate_site_evicts_cache_and_rejects_ingest() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    // Warm site_cache via a successful ingest.
    assert_eq!(
        post_browser_event(
            ctx.state.clone(),
            &site.public_key,
            "pageview",
            "https://test.example.com/",
        )
        .await,
        StatusCode::NO_CONTENT
    );

    // Deactivate via HTTP patch (must evict cache).
    let (status, patched) = send_json(
        ctx.state.clone(),
        "PATCH",
        &format!("/api/v1/sites/{}", site.id),
        &token,
        Some(serde_json::json!({"is_active": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["is_active"], false);

    // Ingest with the same public key must now fail (meta filters inactive).
    let status = post_browser_event(
        ctx.state.clone(),
        &site.public_key,
        "pageview",
        "https://test.example.com/after-deactivate",
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "inactive site must not accept beacons"
    );
}

#[tokio::test]
async fn create_site_requires_domain_and_name() {
    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    for body in [
        serde_json::json!({"domain": "", "name": "Ok"}),
        serde_json::json!({"domain": "x.example", "name": ""}),
        serde_json::json!({"domain": "  ", "name": "  "}),
    ] {
        let (status, err) = send_json(
            ctx.state.clone(),
            "POST",
            "/api/v1/sites",
            &token,
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body={body} err={err}");
    }

    let (status, created) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/sites",
        &token,
        Some(serde_json::json!({
            "domain": "fresh.example.com",
            "name": "Fresh"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["domain"], "fresh.example.com");
    assert!(created["public_key"].as_str().unwrap().len() >= 16);
}

// ---- P1: session cookie auth for JSON API ----

#[tokio::test]
async fn session_cookie_authorizes_json_api() {
    use stomatopod_web::middleware::auth::SESSION_COOKIE;

    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);

    // Cookie only (no Authorization header) — Principal::Session path.
    let req = Request::builder()
        .uri("/api/v1/sites")
        .header("cookie", format!("{SESSION_COOKIE}={token}"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    assert!(!json["sites"].as_array().unwrap().is_empty());

    // Tampered cookie is rejected.
    let req = Request::builder()
        .uri("/api/v1/sites")
        .header("cookie", format!("{SESSION_COOKIE}=not-a-real-session"))
        .body(Body::empty())
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// ---- P1: password change validation edges ----

#[tokio::test]
async fn change_password_rejects_weak_and_oversized() {
    use stomatopod_web::middleware::auth::sign_session_bound;

    let ctx = setup().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let password = "long-enough-password";
    let hash = hash_password(password);
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "pwd@example.com".into(),
        password_hash: hash.clone(),
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    ctx.backend.meta.create_user(&user).await.unwrap();
    let token = sign_session_bound(&ctx.secret, &user.id.to_string(), 3600, &hash);

    // Too short.
    let (status, err) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/me/password",
        &token,
        Some(serde_json::json!({
            "current_password": password,
            "new_password": "short"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert!(
        err["error"]
            .as_str()
            .unwrap_or("")
            .contains("12 characters"),
        "{err}"
    );

    // Oversize (DoS cap).
    let long = "x".repeat(129);
    let (status, err) = send_json(
        ctx.state.clone(),
        "POST",
        "/api/v1/me/password",
        &token,
        Some(serde_json::json!({
            "current_password": password,
            "new_password": long
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert!(
        err["error"]
            .as_str()
            .unwrap_or("")
            .contains("128 characters"),
        "{err}"
    );
}

// ---- P1: analytics routes with non-zero data ----

#[tokio::test]
async fn analytics_dimension_routes_return_data_after_ingest() {
    let ctx = setup_for_data().await;
    let (site, token) = site_and_token(&ctx).await;
    seed_browser_pageviews(&ctx, &site, 3).await;
    wait_for_pageviews(ctx.state.clone(), site.id, &token, 3).await;

    for dim in [
        "top-browsers",
        "top-devices",
        "top-countries",
        "top-os",
        "top-pages",
    ] {
        let (status, json) = get_json(
            ctx.state.clone(),
            &format!("/api/v1/sites/{}/{dim}?range=7d", site.id),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{dim}: {json}");
        let rows = json["rows"].as_array().expect("rows");
        let total: u64 = rows
            .iter()
            .map(|r| r["pageviews"].as_u64().unwrap_or(0))
            .sum();
        assert!(total >= 1, "{dim} should reflect ingested traffic: {json}");
    }

    // Compare attaches a prior-window block even with live data.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/pageviews?range=7d&compare=1", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json.get("comparison").is_some(), "{json}");
    assert!(json["total_pageviews"].as_u64().unwrap() >= 3);

    // Filter that matches Chrome (our CHROME_UA) still returns rows.
    let (status, json) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/top-pages?range=7d&filter=browser:eq:Chrome",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        !json["rows"].as_array().unwrap().is_empty(),
        "Chrome filter should keep our seeded rows: {json}"
    );
}

#[tokio::test]
async fn events_api_filters_by_event_name_after_key_ingest() {
    let ctx = setup_for_data().await;
    let org = make_org();
    ctx.backend.meta.create_org(&org).await.unwrap();
    let site = make_site(org.id);
    ctx.backend.meta.create_site(&site).await.unwrap();
    let token = sign_session(&ctx.secret, &Ulid::new().to_string(), 3600);
    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_ingest(org.id, site.id, "backend".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();

    for name in ["signup", "signup", "purchase"] {
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/ingest")
            .header("authorization", format!("Bearer {plaintext}"))
            .header("content-type", "application/json")
            .body(Body::from(format!(r#"{{"name":"{name}"}}"#)))
            .unwrap();
        assert_eq!(
            make_app(ctx.state.clone())
                .oneshot(req)
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    let json = loop {
        let (status, json) = get_json(
            ctx.state.clone(),
            &format!("/api/v1/sites/{}/events?range=7d&name=signup", site.id),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let rows = json["rows"].as_array().cloned().unwrap_or_default();
        if rows.iter().any(|r| r["value"].as_str() == Some("signup")) {
            break json;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out waiting for signup events: {json}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let rows = json["rows"].as_array().unwrap();
    assert!(
        rows.iter().all(|r| r["value"].as_str() != Some("purchase")),
        "name=signup must exclude purchase: {json}"
    );
}

// ---- P1: first-boot bootstrap ----

#[tokio::test]
async fn bootstrap_self_hosted_creates_admin_and_is_idempotent() {
    use stomatopod_core::config::Config;
    use stomatopod_web::server::bootstrap_self_hosted;

    let dir = tempfile::tempdir().unwrap();
    let cfg_emb = EmbeddedConfig {
        data_dir: dir.path().to_path_buf(),
        allow_ephemeral: true,
        ..Default::default()
    };
    let backend = Arc::new(EmbeddedBackend::open(&cfg_emb).await.unwrap());
    let meta: Arc<dyn MetaStore> = backend.clone();
    let config = Config::default();

    // Missing password fails on empty DB.
    std::env::remove_var("STOMATOPOD_ADMIN_PASSWORD");
    std::env::remove_var("STOMATOPOD_ADMIN_EMAIL");
    let err = bootstrap_self_hosted(&meta, &config)
        .await
        .expect_err("missing password");
    assert!(
        err.to_string().contains("STOMATOPOD_ADMIN_PASSWORD"),
        "{err}"
    );

    // Short password fails.
    std::env::set_var("STOMATOPOD_ADMIN_PASSWORD", "tooshort");
    let err = bootstrap_self_hosted(&meta, &config)
        .await
        .expect_err("short password");
    assert!(err.to_string().contains("at least"), "{err}");

    // Happy path.
    std::env::set_var("STOMATOPOD_ADMIN_PASSWORD", "bootstrap-password-ok");
    std::env::set_var("STOMATOPOD_ADMIN_EMAIL", "owner@bootstrap.test");
    bootstrap_self_hosted(&meta, &config)
        .await
        .expect("first boot");

    let orgs = meta.list_orgs().await.unwrap();
    assert_eq!(orgs.len(), 1);
    let user = meta
        .get_user_by_email("owner@bootstrap.test")
        .await
        .unwrap()
        .expect("admin user");
    assert_eq!(user.org_id, orgs[0].id);

    // Second boot is a no-op even if env is cleared.
    std::env::remove_var("STOMATOPOD_ADMIN_PASSWORD");
    bootstrap_self_hosted(&meta, &config)
        .await
        .expect("idempotent");
    assert_eq!(meta.list_orgs().await.unwrap().len(), 1);

    std::env::remove_var("STOMATOPOD_ADMIN_EMAIL");
}

// ---- Sources, metrics and imports ----

/// Org + source + ingest key + session token for the data API tests.
async fn source_with_ingest_key(ctx: &TestCtx) -> (Site, String, String) {
    let (site, token) = site_and_token(ctx).await;
    let (key, plaintext) =
        stomatopod_core::domain::api_key::ApiKey::new_ingest(site.org_id, site.id, "data".into());
    ctx.backend.meta.create_api_key(&key).await.unwrap();
    (site, plaintext, token)
}

async fn post_raw(
    state: Arc<AppState>,
    uri: &str,
    key: &str,
    content_type: &str,
    body: impl Into<Body>,
) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", content_type)
        .body(body.into())
        .unwrap();
    let resp = make_app(state).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = body_bytes(resp).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// Poll a read URL until `ready(json)` holds (Parquet flush is async).
async fn wait_for_json(
    state: Arc<AppState>,
    uri: &str,
    token: &str,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let mut last = serde_json::Value::Null;
    for _ in 0..60 {
        let (status, json) = get_json(state.clone(), uri, token).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {json}");
        if ready(&json) {
            return json;
        }
        last = json;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting on {uri}; last response: {last}");
}

#[tokio::test]
async fn metrics_ingest_then_query_grouped_series() {
    let ctx = setup_for_data().await;
    let (site, key, token) = source_with_ingest_key(&ctx).await;
    let t0 = (Utc::now() - chrono::Duration::minutes(30)).to_rfc3339();
    let t0_ms = (Utc::now() - chrono::Duration::minutes(29)).timestamp_millis();
    let body = serde_json::json!({ "points": [
        { "name": "cpu.usage", "value": 10.0, "timestamp": t0, "tags": { "host": "a" } },
        { "name": "cpu.usage", "value": 30.0, "timestamp": t0_ms, "tags": { "host": "a" } },
        { "name": "cpu.usage", "value": 50.0, "timestamp": t0, "tags": { "host": "b" } },
    ]});
    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/metrics",
        &key,
        "application/json",
        body.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{json}");
    assert_eq!(json["accepted"], 3);

    let uri = format!(
        "/api/v1/sources/{}/metrics/cpu.usage?range=24h&bucket=1d&agg=avg&group_by=host",
        site.id
    );
    let json = wait_for_json(ctx.state.clone(), &uri, &token, |j| {
        j["series"].as_array().is_some_and(|s| s.len() == 2)
    })
    .await;
    assert_eq!(json["series"][0]["group"], "a");
    assert_eq!(json["series"][0]["points"][0]["value"], 20.0);
    assert_eq!(json["series"][1]["group"], "b");
    assert_eq!(json["bucket_secs"], 86_400);

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sites/{}/metrics/cpu.usage?range=24h&bucket=1d&tag=host:b&agg=sum",
            site.id
        ),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["series"].as_array().unwrap().len(), 1);
    assert_eq!(json["series"][0]["points"][0]["value"], 50.0);

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/metrics", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["metrics"][0]["name"], "cpu.usage");
    assert_eq!(json["metrics"][0]["points"], 3);
    assert_eq!(json["metrics"][0]["tag_keys"][0], "host");
}

#[tokio::test]
async fn metrics_ingest_validates_and_requires_ingest_key() {
    let ctx = setup().await;
    let (site, key, token) = source_with_ingest_key(&ctx).await;

    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/metrics",
        &key,
        "application/json",
        r#"[{"name":"ok","value":1},{"name":"bad name","value":2}]"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["row"], 1);

    // A read key (or a session token) cannot ingest.
    let (rk, read_plain) = stomatopod_core::domain::api_key::ApiKey::new_read(
        site.org_id,
        Some(site.id),
        "reader".into(),
    );
    ctx.backend.meta.create_api_key(&rk).await.unwrap();
    for bearer in [read_plain.as_str(), token.as_str()] {
        let (status, _) = post_raw(
            ctx.state.clone(),
            "/api/v1/metrics",
            bearer,
            "application/json",
            r#"[{"name":"cpu","value":1}]"#,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    // Bad query parameters on the read side.
    let (status, _) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/metrics/cpu?agg=median", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/metrics/cpu?range=30d&bucket=1s", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "too many buckets");
}

#[tokio::test]
async fn csv_import_loads_wide_file_with_extra_tags() {
    let ctx = setup_for_data().await;
    let (site, key, token) = source_with_ingest_key(&ctx).await;
    let t1 = Utc::now() - chrono::Duration::minutes(10);
    let t2 = t1 + chrono::Duration::minutes(1);
    let csv = format!(
        "time,temp_c,pressure_kpa\n{},21.5,101.2\n{},,101.4\n",
        t1.to_rfc3339(),
        t2.timestamp()
    );
    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/import/metrics?tag=device:pump-7",
        &key,
        "text/csv",
        csv,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{json}");
    assert_eq!(json["accepted"], 3);

    let uri = format!("/api/v1/sites/{}/metrics?range=1d", site.id);
    let json = wait_for_json(ctx.state.clone(), &uri, &token, |j| {
        j["metrics"].as_array().is_some_and(|m| m.len() == 2)
    })
    .await;
    assert_eq!(json["metrics"][0]["name"], "pressure_kpa");
    assert_eq!(json["metrics"][0]["points"], 2);
    assert_eq!(json["metrics"][1]["tag_keys"][0], "device");

    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/import/metrics",
        &key,
        "text/csv",
        "time,temp_c\n2026-12-01T08:00:00Z,hot\n",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["row"], 2);
}

#[tokio::test]
async fn event_batch_and_ndjson_import_accept_events() {
    let ctx = setup().await;
    let (_site, key, _token) = source_with_ingest_key(&ctx).await;

    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/events",
        &key,
        "application/json",
        r#"{"events":[{"name":"signup","properties":{"plan":"pro"}},{"name":"login","session_id":"u1"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{json}");
    assert_eq!(json["accepted"], 2);

    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/events",
        &key,
        "application/json",
        r#"[{"name":"ok"},{"name":" "}]"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["row"], 1);

    let (status, json) = post_raw(
        ctx.state.clone(),
        "/api/v1/import/events",
        &key,
        "application/x-ndjson",
        "{\"name\":\"a\"}\n{\"name\":\"b\",\"timestamp\":1796112000000}\n",
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{json}");
    assert_eq!(json["accepted"], 2);
}

#[tokio::test]
async fn sources_endpoint_creates_non_web_source() {
    let ctx = setup().await;
    let (_site, token) = site_and_token(&ctx).await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/sources")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"Pump fleet","kind":"file"}"#))
        .unwrap();
    let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    assert_eq!(json["kind"], "file");
    assert_eq!(json["domain"], "");

    let (status, json) = get_json(ctx.state.clone(), "/api/v1/sources", &token).await;
    assert_eq!(status, StatusCode::OK);
    let kinds: Vec<_> = json["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap().to_string())
        .collect();
    assert!(kinds.contains(&"web".to_string()) && kinds.contains(&"file".to_string()));

    // Web sources still need a domain; unknown kinds are rejected.
    for body in [r#"{"name":"x"}"#, r#"{"name":"x","kind":"ftp"}"#] {
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/sources")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let resp = make_app(ctx.state.clone()).oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
    }
}

// ---- SQL and saved queries ----

#[tokio::test]
async fn sql_endpoint_and_saved_queries() {
    let ctx = setup_for_data().await;
    let (site, key, token) = source_with_ingest_key(&ctx).await;
    let t0 = (Utc::now() - chrono::Duration::minutes(5)).to_rfc3339();
    let body = serde_json::json!([
        { "name": "temp", "value": 20.0, "timestamp": t0, "tags": { "room": "a" } },
        { "name": "temp", "value": 24.0, "timestamp": t0, "tags": { "room": "b" } },
    ]);
    let (status, _) = post_raw(
        ctx.state.clone(),
        "/api/v1/metrics",
        &key,
        "application/json",
        body.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for_json(
        ctx.state.clone(),
        &format!("/api/v1/sources/{}/metrics?range=1d", site.id),
        &token,
        |j| j["metrics"].as_array().is_some_and(|m| !m.is_empty()),
    )
    .await;

    let sql_uri = format!("/api/v1/sources/{}/sql", site.id);
    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &sql_uri,
        &token,
        Some(serde_json::json!({ "sql": "SELECT avg(value) AS v, count(*) AS n FROM metrics" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["rows"][0]["v"], 22.0);
    assert_eq!(json["rows"][0]["n"], 2);
    assert_eq!(json["columns"][0]["name"], "v");
    assert_eq!(json["truncated"], false);

    // Refused and broken SQL are 400s with a message.
    for sql in ["DROP TABLE metrics", "SELECT * FROM nope", ""] {
        let (status, json) = send_json(
            ctx.state.clone(),
            "POST",
            &sql_uri,
            &token,
            Some(serde_json::json!({ "sql": sql })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{sql}: {json}");
        assert!(json["error"].is_string());
    }
    let (status, _) = send_json(
        ctx.state.clone(),
        "POST",
        &sql_uri,
        &token,
        Some(serde_json::json!({ "sql": "SELECT 1", "limit": 0 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Ingest keys cannot read.
    let (status, _) = send_json(
        ctx.state.clone(),
        "POST",
        &sql_uri,
        &key,
        Some(serde_json::json!({ "sql": "SELECT 1" })),
    )
    .await;
    assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN);

    // Saved queries: create, list, run, replace, delete.
    let q_uri = format!("/api/v1/sources/{}/queries/temp-by-room", site.id);
    let (status, json) = send_json(
        ctx.state.clone(),
        "PUT",
        &q_uri,
        &token,
        Some(serde_json::json!({
            "sql": "SELECT json_get_str(tags, 'room') AS room, max(value) AS v FROM metrics GROUP BY 1 ORDER BY 1",
            "description": "Peak temperature per room",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["name"], "temp-by-room");
    let id = json["id"].clone();

    let (status, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("{q_uri}/run"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["rows"][0]["room"], "a");
    assert_eq!(json["rows"][1]["v"], 24.0);

    let (status, json) = send_json(
        ctx.state.clone(),
        "PUT",
        &q_uri,
        &token,
        Some(serde_json::json!({ "sql": "SELECT 1 AS one" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["id"], id, "re-saving keeps the id");
    let (_, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("{q_uri}/run"),
        &token,
        Some(serde_json::json!({ "limit": 5 })),
    )
    .await;
    assert_eq!(json["rows"][0]["one"], 1);

    let (status, json) = get_json(
        ctx.state.clone(),
        &format!("/api/v1/sites/{}/queries", site.id),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["queries"].as_array().unwrap().len(), 1);

    let (status, _) = send_json(
        ctx.state.clone(),
        "PUT",
        &format!("/api/v1/sources/{}/queries/bad%20name", site.id),
        &token,
        Some(serde_json::json!({ "sql": "SELECT 1" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = send_json(ctx.state.clone(), "DELETE", &q_uri, &token, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send_json(ctx.state.clone(), "DELETE", &q_uri, &token, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("{q_uri}/run"),
        &token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

// ---- OTLP metrics ----

#[tokio::test]
async fn otlp_metrics_protobuf_gzip_and_json() {
    use prost::Message;
    use std::io::Write;
    use stomatopod_ingest::otlp::*;

    let ctx = setup_for_data().await;
    let (site, key, token) = source_with_ingest_key(&ctx).await;
    let nanos = (Utc::now() - chrono::Duration::minutes(5))
        .timestamp_nanos_opt()
        .unwrap() as u64;
    let kv = |k: &str, v: &str| KeyValue {
        key: k.into(),
        value: Some(AnyValue {
            string_value: Some(v.into()),
            ..Default::default()
        }),
    };
    let req = ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(Resource {
                attributes: vec![kv("service.name", "checkout")],
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![Metric {
                    name: "orders.pending".into(),
                    gauge: Some(Gauge {
                        data_points: vec![NumberDataPoint {
                            attributes: vec![kv("region", "eu")],
                            time_unix_nano: nanos,
                            as_int: Some(4),
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                }],
            }],
        }],
    };
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&req.encode_to_vec()).unwrap();
    let body = gz.finish().unwrap();

    let send = |uri: &'static str, ct: &'static str, gzip: bool, bearer: String, body: Vec<u8>| {
        let state = ctx.state.clone();
        async move {
            let mut b = Request::builder()
                .method("POST")
                .uri(uri)
                .header("authorization", format!("Bearer {bearer}"))
                .header("content-type", ct);
            if gzip {
                b = b.header("content-encoding", "gzip");
            }
            let resp = make_app(state)
                .oneshot(b.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let ct = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            (status, ct, body_bytes(resp).await)
        }
    };

    let (status, ct, bytes) = send(
        "/v1/metrics",
        "application/x-protobuf",
        true,
        key.clone(),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(ct, "application/x-protobuf");
    assert!(ExportMetricsServiceResponse::decode(bytes.as_ref())
        .unwrap()
        .partial_success
        .is_none());

    // JSON, with one bad metric name reported as a partial success.
    let json = serde_json::json!({ "resourceMetrics": [{ "scopeMetrics": [{ "metrics": [
        { "name": "orders.pending", "gauge": { "dataPoints": [
            { "timeUnixNano": nanos.to_string(), "asDouble": 6.0,
              "attributes": [{ "key": "region", "value": { "stringValue": "us" } }] }
        ]}},
        { "name": "bad name", "gauge": { "dataPoints": [{ "asDouble": 1.0 }] } }
    ]}]}]});
    let (status, ct, bytes) = send(
        "/api/v1/otlp/v1/metrics",
        "application/json",
        false,
        key.clone(),
        json.to_string().into_bytes(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct, "application/json");
    let resp: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp["partialSuccess"]["rejectedDataPoints"], 1);

    let (status, _, _) = send(
        "/v1/metrics",
        "text/plain",
        false,
        key.clone(),
        b"x".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (status, _, _) = send(
        "/v1/metrics",
        "application/x-protobuf",
        false,
        key.clone(),
        b"\xff\xff\xff".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send(
        "/v1/metrics",
        "application/json",
        false,
        token.clone(),
        b"{}".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let json = wait_for_json(
        ctx.state.clone(),
        &format!(
            "/api/v1/sources/{}/metrics/orders.pending?range=24h&bucket=1d&agg=sum&group_by=region",
            site.id
        ),
        &token,
        |j| j["series"].as_array().is_some_and(|s| s.len() == 2),
    )
    .await;
    assert_eq!(json["series"][0]["group"], "eu");
    assert_eq!(json["series"][0]["points"][0]["value"], 4.0);
    assert_eq!(json["series"][1]["points"][0]["value"], 6.0);

    let (_, json) = send_json(
        ctx.state.clone(),
        "POST",
        &format!("/api/v1/sources/{}/sql", site.id),
        &token,
        Some(serde_json::json!({
            "sql": "SELECT DISTINCT json_get_str(tags, 'service.name') AS svc FROM metrics WHERE json_get_str(tags, 'region') = 'eu'"
        })),
    )
    .await;
    assert_eq!(json["rows"][0]["svc"], "checkout");
}

// ---- Metric, event count and SQL alerts ----

#[tokio::test]
async fn threshold_alerts_validate_preview_and_fire() {
    use stomatopod_core::domain::{
        alert_channel::{AlertChannel, AlertChannelKind},
        metric::MetricPoint,
    };

    let ctx = setup_for_data().await;
    let (site, token) = site_and_token(&ctx).await;
    ctx.backend
        .meta
        .create_alert_channel(&AlertChannel {
            id: Ulid::new(),
            site_id: site.id,
            kind: AlertChannelKind::Webhook,
            url: "http://example.invalid/hook".into(),
            secret: None,
            created_at: Utc::now(),
            last_error_at: None,
        })
        .await
        .unwrap();

    // Two hosts reporting cpu.usage in the last few minutes.
    let now = Utc::now();
    let pt = |secs_ago: i64, v: f64, host: &str| MetricPoint {
        source_id: site.id,
        name: "cpu.usage".into(),
        timestamp: now - chrono::Duration::seconds(secs_ago),
        value: v,
        tags: [("host".to_string(), host.to_string())].into(),
    };
    ctx.backend
        .ingest_metrics(vec![
            pt(120, 50.0, "a"),
            pt(60, 97.0, "a"),
            pt(90, 10.0, "b"),
        ])
        .await
        .unwrap();
    for _ in 0..50 {
        let r = ctx
            .backend
            .run_sql(site.id, "SELECT count(*) AS n FROM metrics", 1)
            .await
            .unwrap();
        if r.rows[0]["n"].as_u64() == Some(3) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let alerts = format!("/api/v1/sites/{}/analytics-alerts", site.id);
    let preview = format!("{alerts}/preview");
    let post = |uri: String, body: serde_json::Value| {
        let state = ctx.state.clone();
        let token = token.clone();
        async move { send_json(state, "POST", &uri, &token, Some(body)).await }
    };

    // Max cpu on host a over 5 minutes is 97: fires above 90.
    let metric = serde_json::json!({
        "type": "metric_threshold", "metric": "cpu.usage", "agg": "max",
        "tags": [{"key": "host", "value": "a"}],
        "op": "above", "threshold": 90, "window_minutes": 5,
    });
    let (status, json) = post(preview.clone(), metric.clone()).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["value"], 97.0);
    assert_eq!(json["fires"], true);
    assert_eq!(
        json["summary"],
        "max of cpu.usage {host=a} over 5 min above 90"
    );
    // Host b stays under it.
    let mut b = metric.clone();
    b["tags"] = serde_json::json!([{"key": "host", "value": "b"}]);
    let (_, json) = post(preview.clone(), b).await;
    assert_eq!(json["value"], 10.0);
    assert_eq!(json["fires"], false);

    // No signups in the last hour: an "event count below 1" alert fires.
    let events = serde_json::json!({
        "type": "event_count", "event": "signup", "op": "below",
        "threshold": 1, "window_minutes": 60,
    });
    let (_, json) = post(preview.clone(), events.clone()).await;
    assert_eq!(json["value"], 0.0, "{json}");
    assert_eq!(json["fires"], true);

    // SQL value: the first column of the first row.
    let sql = serde_json::json!({
        "type": "sql_value", "op": "above", "threshold": 2,
        "sql": "SELECT count(*) AS points FROM metrics WHERE name = 'cpu.usage'",
    });
    let (_, json) = post(preview.clone(), sql.clone()).await;
    assert_eq!(json["value"], 3.0, "{json}");
    assert_eq!(json["fires"], true);

    // Validation: bad SQL, bad metric name, unknown op.
    for bad in [
        serde_json::json!({"type": "sql_value", "threshold": 1, "sql": "SELECT FROM"}),
        serde_json::json!({"type": "sql_value", "threshold": 1}),
        serde_json::json!({"type": "metric_threshold", "threshold": 1, "metric": "a b"}),
        serde_json::json!({"type": "event_count", "threshold": 1, "op": "sideways"}),
        serde_json::json!({"type": "metric_threshold", "threshold": 1, "metric": "m", "agg": "p99"}),
    ] {
        let (status, json) = post(alerts.clone(), bad.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad} -> {json}");
    }

    // Create all three, then the evaluator fires each once.
    let mut ids = Vec::new();
    for body in [metric, events, sql] {
        let (status, json) = post(alerts.clone(), body).await;
        assert_eq!(status, StatusCode::CREATED, "{json}");
        ids.push(Ulid::from_string(json["id"].as_str().unwrap()).unwrap());
    }
    let backend: Arc<dyn stomatopod_core::traits::StorageBackend> = ctx.backend.clone();
    let meta: Arc<dyn stomatopod_core::traits::MetaStore> = ctx.backend.clone();
    let client = reqwest::Client::new();
    let webhook = stomatopod_web::alerts::sinks::WebhookSink::new(client.clone());
    let slack = stomatopod_web::alerts::sinks::SlackSink::new(client.clone());
    let telegram = stomatopod_web::alerts::sinks::TelegramSink::new(client);
    for id in &ids {
        let alert = ctx
            .backend
            .meta
            .get_analytics_alert(*id)
            .await
            .unwrap()
            .unwrap();
        let fired = stomatopod_web::alerts::process_alert(
            &alert,
            &backend,
            &meta,
            &webhook,
            &slack,
            &telegram,
            Utc::now(),
        )
        .await;
        assert!(fired, "{:?} should fire", alert.kind);
        let fire = ctx
            .backend
            .meta
            .last_analytics_alert_fire(*id)
            .await
            .unwrap()
            .unwrap();
        assert!(fire.payload["summary"].as_str().is_some());
    }

    // The list carries the summary and when each alert last fired.
    let (_, list) = get_json(ctx.state.clone(), &alerts, &token).await;
    let rows = list["alerts"].as_array().unwrap();
    let metric_row = rows
        .iter()
        .find(|a| a["kind"] == "metric_threshold")
        .unwrap();
    assert!(metric_row["last_fired_at"].is_string(), "{metric_row}");
    assert_eq!(metric_row["config"]["metric"], "cpu.usage");
    let traffic = rows.iter().find(|a| a["kind"] == "traffic_spike").unwrap();
    assert!(traffic["last_fired_at"].is_null());
    assert_eq!(
        traffic["summary"],
        "pageviews up 100% on the previous 60 min"
    );
}

// ---- OTLP over gRPC (HTTP/2 without TLS) ----

#[tokio::test]
async fn otlp_grpc_export_over_h2c() {
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use prost::Message;
    use std::io::Write;
    use stomatopod_ingest::otlp::*;

    let ctx = setup_for_data().await;
    let (site, key, _token) = source_with_ingest_key(&ctx).await;

    // A real server, like `stomatopod serve`, so HTTP/2 is negotiated.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(ctx.state.clone());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let nanos = (Utc::now() - chrono::Duration::minutes(1))
        .timestamp_nanos_opt()
        .unwrap() as u64;
    let req = ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![Metric {
                    name: "queue.depth".into(),
                    gauge: Some(Gauge {
                        data_points: vec![NumberDataPoint {
                            time_unix_nano: nanos,
                            as_double: Some(12.5),
                            ..Default::default()
                        }],
                    }),
                    ..Default::default()
                }],
            }],
        }],
    };
    // gzip-compressed message, as the Collector sends by default.
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&req.encode_to_vec()).unwrap();
    let z = gz.finish().unwrap();
    let mut framed = vec![1u8];
    framed.extend_from_slice(&(z.len() as u32).to_be_bytes());
    framed.extend_from_slice(&z);

    let call = |bearer: String, body: Vec<u8>| async move {
        let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tcp))
                .await
                .unwrap();
        tokio::spawn(conn);
        let req = hyper::Request::builder()
            .method("POST")
            .uri(format!(
                "http://{addr}/opentelemetry.proto.collector.metrics.v1.MetricsService/Export"
            ))
            .header("content-type", "application/grpc")
            .header("te", "trailers")
            .header("grpc-encoding", "gzip")
            .header("authorization", format!("Bearer {bearer}"))
            .body(http_body_util::Full::new(bytes::Bytes::from(body)))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.version(), hyper::Version::HTTP_2);
        let headers = resp.headers().clone();
        let collected = resp.into_body().collect().await.unwrap();
        let trailers = collected.trailers().cloned();
        (headers, trailers, collected.to_bytes())
    };

    // Wrong key: trailers-only UNAUTHENTICATED.
    let (headers, _, _) = call("nope".into(), framed.clone()).await;
    assert_eq!(headers["grpc-status"], "16");

    let (headers, trailers, body) = call(key.clone(), framed).await;
    assert_eq!(headers["content-type"], "application/grpc");
    assert_eq!(trailers.expect("trailers")["grpc-status"], "0");
    assert_eq!(body[0], 0, "uncompressed reply frame");
    let len = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
    assert_eq!(body.len(), 5 + len);

    // The point lands like an OTLP/HTTP one.
    let mut found = false;
    for _ in 0..50 {
        let r = ctx
            .backend
            .run_sql(
                site.id,
                "SELECT value FROM metrics WHERE name = 'queue.depth'",
                10,
            )
            .await
            .unwrap();
        if let Some(row) = r.rows.first() {
            assert_eq!(row["value"], 12.5);
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(found, "gRPC export should be stored");
}
