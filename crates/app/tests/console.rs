//! Render console pages through the same tower service the server mounts.

use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
    time::Duration,
};

use dashmap::DashMap;
use http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use stomatopod_api::{
    digest::ChannelNotifier,
    middleware::auth::Principal,
    state::{ApiKeyCacheEntry, AppState},
};
use stomatopod_core::{
    config::{AuthConfig, Config, EmbeddedConfig},
    domain::{
        api_key::{ApiKey, ApiKeyScope},
        event::{DeviceType, Event, EventKind},
        metric::MetricPoint,
        org::{Organization, Plan},
        site::{Site, SourceKind},
    },
};
use stomatopod_ingest::geo::GeoLookup;
use stomatopod_store::embedded::EmbeddedBackend;
use topcoat::asset::AssetBundle;
use ulid::Ulid;

/// Bundle this test binary's assets once per process.
fn assets() -> AssetBundle {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        stomatopod_app::bundle_assets(&exe, dir.path()).unwrap();
        dir
    });
    AssetBundle::load_dir(dir.path()).unwrap()
}

pub struct Ctx {
    pub state: Arc<AppState>,
    pub org: Organization,
    _dir: tempfile::TempDir,
}

pub async fn setup() -> Ctx {
    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(
        EmbeddedBackend::open(&EmbeddedConfig {
            data_dir: dir.path().to_path_buf(),
            wal_fsync_interval_ms: 0,
            parquet_flush_rows: 10_000,
            parquet_flush_interval_s: 1,
            allow_ephemeral: true,
            ..Default::default()
        })
        .await
        .unwrap(),
    );
    let (ingest_tx, _rx) = tokio::sync::mpsc::channel(16);
    let state = Arc::new(AppState {
        backend: backend.clone(),
        meta: backend.clone(),
        config: Arc::new(Config {
            auth: AuthConfig {
                secret_key: "test".into(),
                ..AuthConfig::default()
            },
            ..Config::default()
        }),
        tracker_hash: "t".into(),
        ingest_tx,
        site_cache: Arc::new(DashMap::new()),
        api_key_cache: Arc::new(DashMap::new()),
        geo: Arc::new(GeoLookup::new(None)),
        digest_notifier: Arc::new(ChannelNotifier),
        login_failures: Arc::new(DashMap::new()),
    });
    let org = Organization {
        id: Ulid::new(),
        name: "Org".into(),
        slug: "org".into(),
        plan: Plan::SelfHosted,
        created_at: chrono::Utc::now(),
    };
    state.meta.create_org(&org).await.unwrap();
    Ctx {
        state,
        org,
        _dir: dir,
    }
}

pub async fn add_source(ctx: &Ctx, name: &str, kind: SourceKind) -> Site {
    let site = Site {
        id: Ulid::new(),
        org_id: ctx.org.id,
        domain: format!("{}.example.test", name.to_lowercase().replace(' ', "-")),
        name: name.into(),
        timezone: "UTC".into(),
        public_key: Ulid::new().to_string(),
        created_at: chrono::Utc::now(),
        is_active: true,
        kind,
    };
    ctx.state.meta.create_site(&site).await.unwrap();
    site
}

/// A response's status, `Location` header and body.
pub struct Reply {
    pub status: StatusCode,
    pub location: Option<String>,
    pub body: String,
}

/// Send a request as a dashboard user (what the axum auth layer records).
pub async fn send(ctx: &Ctx, req: Request<String>, principal: Option<Principal>) -> Reply {
    let mut req = req;
    if let Some(p) = principal {
        req.extensions_mut().insert(p);
    }
    let svc = stomatopod_app::service(ctx.state.clone(), assets());
    let resp = svc.oneshot(req).await.unwrap();
    let status = resp.status();
    let location = resp
        .headers()
        .get(http::header::LOCATION)
        .map(|v| v.to_str().unwrap().to_string());
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    Reply {
        status,
        location,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

pub async fn get(ctx: &Ctx, uri: &str) -> (StatusCode, String) {
    let r = send(
        ctx,
        Request::get(uri).body(String::new()).unwrap(),
        Some(Principal::Session),
    )
    .await;
    (r.status, r.body)
}

/// POST a URL-encoded form.
pub async fn post(ctx: &Ctx, uri: &str, form: &[(&str, &str)]) -> Reply {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    let req = Request::post(uri)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .unwrap();
    send(ctx, req, Some(Principal::Session)).await
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn event(source: Ulid, name: &str, minutes_ago: i64) -> Event {
    let at = chrono::Utc::now() - chrono::Duration::minutes(minutes_ago);
    Event {
        id: Ulid::new(),
        site_id: source,
        name: name.into(),
        kind: EventKind::Custom,
        timestamp: at,
        received_at: at,
        url: "https://example.test/".into(),
        referrer: None,
        utm_source: None,
        utm_medium: None,
        utm_campaign: None,
        utm_term: None,
        utm_content: None,
        browser: "Firefox".into(),
        browser_version: "120".into(),
        os: "Linux".into(),
        os_version: "6".into(),
        device_type: DeviceType::Desktop,
        screen_width: None,
        screen_height: None,
        language: None,
        ip_anonymized: "127.0.0.0".into(),
        country_code: None,
        region: None,
        city: None,
        session_id: [0u8; 16],
        properties: Some(serde_json::json!({ "plan": "pro" })),
    }
}

fn point(source: Ulid, minutes_ago: i64, value: f64, host: &str) -> MetricPoint {
    MetricPoint {
        source_id: source,
        name: "cpu.usage".into(),
        timestamp: chrono::Utc::now() - chrono::Duration::minutes(minutes_ago),
        value,
        tags: BTreeMap::from([("host".to_string(), host.to_string())]),
    }
}

/// Ingest, then wait until SQL sees `events` events and `points` points.
async fn seed(ctx: &Ctx, source: Ulid, events: Vec<Event>, points: Vec<MetricPoint>) {
    let (want_e, want_p) = (events.len(), points.len());
    ctx.state.backend.ingest_events(events).await.unwrap();
    ctx.state.backend.ingest_metrics(points).await.unwrap();
    let count = |table: &str| {
        let sql = format!("SELECT count(*) AS n FROM {table}");
        let backend = ctx.state.backend.clone();
        async move {
            let r = backend.run_sql(source, &sql, 1).await.unwrap();
            r.rows[0]["n"].as_u64().unwrap_or(0) as usize
        }
    };
    for _ in 0..100 {
        if count("events").await >= want_e && count("metrics").await >= want_p {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("seeded data never became queryable");
}

#[tokio::test]
async fn sources_page_lists_sources_and_links_stylesheet() {
    let ctx = setup().await;
    add_source(&ctx, "Pump telemetry", SourceKind::Http).await;
    add_source(&ctx, "Marketing site", SourceKind::Web).await;
    let (status, html) = get(&ctx, "/console").await;
    assert_eq!(status, StatusCode::OK, "{html}");
    let a = html.find("Marketing site").unwrap();
    let b = html.find("Pump telemetry").unwrap();
    assert!(a < b, "sorted by name");
    assert!(html.contains("/_topcoat/assets/"), "{html}");

    // The stylesheet it links is served.
    let start = html.find("/_topcoat/assets/tailwind").unwrap();
    let end = start + html[start..].find('"').unwrap();
    let (status, css) = get(&ctx, &html[start..end]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(css.contains("--background"));
}

#[tokio::test]
async fn unknown_source_is_404() {
    let ctx = setup().await;
    let (status, _) = get(&ctx, &format!("/console/{}", Ulid::new())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_dashboard_users_get_in() {
    let ctx = setup().await;
    let req = || Request::get("/console").body(String::new()).unwrap();
    let r = send(&ctx, req(), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let key = Principal::ApiKey {
        org_id: ctx.org.id,
        site_id: None,
    };
    let r = send(&ctx, req(), Some(key)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send(&ctx, req(), Some(Principal::User("u".into()))).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn add_source_opens_it_and_checks_input() {
    let ctx = setup().await;
    let r = post(
        &ctx,
        "/console",
        &[("name", "Pumps"), ("kind", "http"), ("domain", "")],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let sources = ctx.state.meta.list_sites(ctx.org.id).await.unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].kind, SourceKind::Http);
    assert_eq!(r.location.unwrap(), format!("/console/{}", sources[0].id));

    let r = post(
        &ctx,
        "/console",
        &[("name", "Site"), ("kind", "web"), ("domain", " ")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Web sources need a domain."), "{}", r.body);
    assert!(r.body.contains(r#"value="Site""#), "keeps what was typed");
    let r = post(&ctx, "/console", &[("name", " "), ("kind", "http")]).await;
    assert!(r.body.contains("Name is required."));
    let r = post(&ctx, "/console", &[("name", "X"), ("kind", "ftp")]).await;
    assert!(r.body.contains("Choose a kind."));
    assert_eq!(
        ctx.state.meta.list_sites(ctx.org.id).await.unwrap().len(),
        1
    );
}

#[tokio::test]
async fn overview_counts_data_and_draws_an_interactive_chart() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    let (status, html) = get(&ctx, &format!("/console/{}", source.id)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("No data yet."), "{html}");
    assert!(html.contains(r#"aria-current="page""#));

    seed(
        &ctx,
        source.id,
        vec![event(source.id, "signup", 5), event(source.id, "signup", 6)],
        vec![point(source.id, 5, 1.0, "a")],
    )
    .await;
    let (_, html) = get(&ctx, &format!("/console/{}", source.id)).await;
    assert!(!html.contains("No data yet."));
    assert!(html.contains("<stoma-chart"), "{html}");
    assert!(html.contains(r#"count="1""#), "one day with events");
    assert!(html.contains(r#"data-x="0""#));
    assert!(html.contains("<stoma-chart-readout"));

    // The element's script is linked and served.
    let start = html.find("/_topcoat/assets/stoma-chart").unwrap();
    let end = start + html[start..].find('"').unwrap();
    let (status, js) = get(&ctx, &html[start..end]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(js.contains("stoma-chart-readout"));
}

#[tokio::test]
async fn metrics_page_charts_a_metric_split_by_tag() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    seed(
        &ctx,
        source.id,
        vec![],
        vec![
            point(source.id, 10, 1.0, "a"),
            point(source.id, 5, 2.0, "a"),
            point(source.id, 5, 7.0, "b"),
        ],
    )
    .await;
    let base = format!("/console/{}/metrics", source.id);
    let (status, html) = get(&ctx, &base).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(
        html.contains("cpu.usage, avg per"),
        "picks the first metric: {html}"
    );

    let (_, html) = get(
        &ctx,
        &format!("{base}?name=cpu.usage&range=1h&agg=max&group_by=host"),
    )
    .await;
    assert!(html.contains("cpu.usage, max per"), "{html}");
    assert!(html.contains(r#"data-value="b 7""#), "{html}");
    assert!(html.contains(r#"data-value="a 2""#), "{html}");
    assert!(html.contains(r#"<option value="host" selected"#), "{html}");

    // A tag the metric doesn't have is ignored, not an error.
    let (status, html) = get(&ctx, &format!("{base}?name=cpu.usage&group_by=nope")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("data-value="), "{html}");
    assert!(!html.contains(r#"data-value="a "#), "not split: {html}");
}

#[tokio::test]
async fn sql_page_runs_queries_and_reports_errors() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    let base = format!("/console/{}/sql", source.id);
    let (status, html) = get(&ctx, &base).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("FROM events"), "shows an example: {html}");
    assert!(
        !html.contains("role=\"status\""),
        "does not run on a plain visit"
    );

    let (_, html) = get(&ctx, &format!("{base}?q=SELECT+41+%2B+1+AS+answer")).await;
    assert!(html.contains("1 row in"), "{html}");
    assert!(html.contains(">answer<"), "{html}");
    assert!(html.contains(">42<"), "{html}");

    let (status, html) = get(&ctx, &format!("{base}?q=SELEC+nonsense")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="alert""#), "{html}");

    let (_, html) = get(&ctx, &format!("{base}?q=DROP+TABLE+events")).await;
    assert!(html.contains(r#"role="alert""#), "read-only: {html}");
}

#[tokio::test]
async fn saved_queries_save_load_and_delete() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    let base = format!("/console/{}/sql", source.id);

    let r = post(
        &ctx,
        &base,
        &[
            ("intent", "save"),
            ("name", "has space"),
            ("sql", "SELECT 1"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Query name:"), "{}", r.body);

    let r = post(
        &ctx,
        &base,
        &[
            ("intent", "save"),
            ("name", "answer"),
            ("sql", "SELECT 42 AS answer"),
            ("description", "The answer"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(r.location.unwrap(), format!("{base}?saved=answer"));
    let saved = ctx
        .state
        .meta
        .get_saved_query(source.id, "answer")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.description.as_deref(), Some("The answer"));

    let (_, html) = get(&ctx, &format!("{base}?saved=answer")).await;
    assert!(html.contains("SELECT 42 AS answer"), "{html}");
    assert!(html.contains(">42<"), "runs it: {html}");
    assert!(html.contains(r#"aria-current="true""#));

    let r = post(&ctx, &base, &[("intent", "delete"), ("name", "answer")]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(
        ctx.state
            .meta
            .get_saved_query(source.id, "answer")
            .await
            .unwrap()
            .is_none()
    );
    let (_, html) = get(&ctx, &base).await;
    assert!(html.contains("None yet."));
}

#[tokio::test]
async fn events_page_lists_recent_events_by_name() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    let base = format!("/console/{}/events", source.id);
    let (_, html) = get(&ctx, &base).await;
    assert!(html.contains("No events yet."), "{html}");

    seed(
        &ctx,
        source.id,
        vec![
            event(source.id, "signup", 3),
            event(source.id, "it's-quoted", 2),
        ],
        vec![],
    )
    .await;
    let (_, html) = get(&ctx, &base).await;
    assert!(html.contains("Latest 2"), "{html}");
    let (_, html) = get(&ctx, &format!("{base}?name=it%27s-quoted")).await;
    assert!(html.contains("Latest 1"), "{html}");
    assert!(html.contains("plan"), "shows properties");
    // A name that doesn't exist shows everything rather than failing.
    let (status, html) = get(&ctx, &format!("{base}?name=%27%3B+DROP")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Latest 2"));
}

#[tokio::test]
async fn keys_show_the_secret_once_and_revoke_evicts_the_cache() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    let other = add_source(&ctx, "Other", SourceKind::Http).await;
    let base = format!("/console/{}/keys", source.id);

    let r = post(
        &ctx,
        &base,
        &[("intent", "create"), ("name", "prod"), ("scope", "ingest")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("sk_live_"), "{}", r.body);
    let keys = ctx.state.meta.list_api_keys(ctx.org.id).await.unwrap();
    assert_eq!(keys.len(), 1);
    let key = &keys[0];
    assert_eq!(key.site_id, Some(source.id));
    assert_eq!(key.scope, ApiKeyScope::Ingest);

    let (_, html) = get(&ctx, &base).await;
    assert!(html.contains(&key.display_prefix));
    let secret_len = "sk_live_".len() + 32;
    assert!(
        !html
            .match_indices("sk_live_")
            .any(|(i, _)| html[i..].len() >= secret_len
                && html[i..i + secret_len]
                    .chars()
                    .skip(8)
                    .all(|c| c.is_ascii_hexdigit())),
        "the secret is not shown again"
    );

    let r = post(
        &ctx,
        &base,
        &[("intent", "create"), ("name", ""), ("scope", "read")],
    )
    .await;
    assert!(r.body.contains("Name the key"));

    // A key of another source can't be revoked from this page.
    let (foreign, _) = ApiKey::new_read(ctx.org.id, Some(other.id), "theirs".into());
    ctx.state.meta.create_api_key(&foreign).await.unwrap();
    let r = post(
        &ctx,
        &base,
        &[("intent", "revoke"), ("id", &foreign.id.to_string())],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(
        ctx.state
            .meta
            .list_api_keys(ctx.org.id)
            .await
            .unwrap()
            .len(),
        2
    );

    ctx.state.api_key_cache.insert(
        "hash".into(),
        ApiKeyCacheEntry {
            org_id: ctx.org.id,
            site_id: Some(source.id),
            key_id: key.id,
            scope: ApiKeyScope::Ingest,
        },
    );
    let r = post(
        &ctx,
        &base,
        &[("intent", "revoke"), ("id", &key.id.to_string())],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location.unwrap(), base);
    let left = ctx.state.meta.list_api_keys(ctx.org.id).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, foreign.id);
    assert!(ctx.state.api_key_cache.is_empty(), "revoked key is evicted");
}
