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
    middleware::auth::{Principal, SESSION_COOKIE, sign_session_bound},
    state::{ApiKeyCacheEntry, AppState},
};
use stomatopod_core::{
    config::{AuthConfig, Config, EmbeddedConfig},
    domain::{
        api_key::{ApiKey, ApiKeyScope},
        event::{DeviceType, Event, EventKind},
        metric::MetricPoint,
        org::{Organization, Plan, User, UserRole},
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
    /// The owner's session cookie (some API handlers need the user).
    pub cookie: String,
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
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: "owner@example.test".into(),
        password_hash: "not-a-real-hash".into(),
        role: UserRole::Owner,
        created_at: chrono::Utc::now(),
    };
    state.meta.create_user(&user).await.unwrap();
    let token = sign_session_bound("test", &user.id.to_string(), 3600, &user.password_hash);
    Ctx {
        state,
        org,
        cookie: format!("{SESSION_COOKIE}={token}"),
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
        req.headers_mut()
            .insert(http::header::COOKIE, ctx.cookie.parse().unwrap());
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
    let (status, html) = get(&ctx, "/").await;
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
    let (status, _) = get(&ctx, &format!("/sites/{}", Ulid::new())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn only_dashboard_users_get_in() {
    let ctx = setup().await;
    let req = || Request::get("/").body(String::new()).unwrap();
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
        "/",
        &[("name", "Pumps"), ("kind", "http"), ("domain", "")],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let sources = ctx.state.meta.list_sites(ctx.org.id).await.unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].kind, SourceKind::Http);
    assert_eq!(r.location.unwrap(), format!("/sites/{}", sources[0].id));

    let r = post(
        &ctx,
        "/",
        &[("name", "Site"), ("kind", "web"), ("domain", " ")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Web sources need a domain."), "{}", r.body);
    assert!(r.body.contains(r#"value="Site""#), "keeps what was typed");
    let r = post(&ctx, "/", &[("name", " "), ("kind", "http")]).await;
    assert!(r.body.contains("Name is required."));
    let r = post(&ctx, "/", &[("name", "X"), ("kind", "ftp")]).await;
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
    let (status, html) = get(&ctx, &format!("/sites/{}", source.id)).await;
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
    let (_, html) = get(&ctx, &format!("/sites/{}", source.id)).await;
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
    let base = format!("/sites/{}/metrics", source.id);
    let (status, html) = get(&ctx, &base).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(
        html.contains("cpu.usage, avg per"),
        "picks the first metric: {html}"
    );
    // Times carry epoch seconds so the chart element shows local time.
    assert!(html.contains(r#"data-fmt="time""#), "{html}");
    assert!(html.contains("data-ts="), "{html}");
    // Every source page offers auto-refresh.
    assert!(html.contains("<stoma-refresh"), "{html}");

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
    let base = format!("/sites/{}/sql", source.id);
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
    let base = format!("/sites/{}/sql", source.id);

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
    let base = format!("/sites/{}/events", source.id);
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
    let base = format!("/sites/{}/keys", source.id);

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

fn pageview(source: Ulid, path: &str, minutes_ago: i64, session: u8) -> Event {
    let mut e = event(source, "pageview", minutes_ago);
    e.kind = EventKind::Pageview;
    e.url = format!("https://example.test{path}");
    e.country_code = Some("DE".into());
    e.utm_source = Some("newsletter".into());
    e.session_id = [session; 16];
    e.properties = None;
    e
}

#[tokio::test]
async fn web_overview_shows_traffic_filters_and_breakdowns() {
    let ctx = setup().await;
    let site = add_source(&ctx, "Blog", SourceKind::Web).await;
    let base = format!("/sites/{}", site.id);

    // No pageviews yet: the tracker snippet leads, with this source's key.
    let (status, html) = get(&ctx, &base).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Start collecting"), "{html}");
    assert!(html.contains(&site.public_key));
    // Websites get the web analytics tabs.
    for tab in ["Funnels", "Campaigns", "Alerts", "Settings"] {
        assert!(html.contains(&format!(">{tab}</a>")), "{tab} tab");
    }

    seed(
        &ctx,
        site.id,
        vec![
            pageview(site.id, "/", 5, 1),
            pageview(site.id, "/pricing", 4, 1),
            pageview(site.id, "/", 3, 2),
        ],
        Vec::new(),
    )
    .await;
    let (_, html) = get(&ctx, &base).await;
    assert!(!html.contains("Start collecting"));
    assert!(html.contains("Pageviews"));
    assert!(html.contains("<stoma-chart"));
    assert!(html.contains("/pricing"), "top pages list it: {html}");
    // A breakdown row links to the filtered view; CSV links keep the range.
    assert!(
        html.contains(&format!(
            r#"href="{base}?filter=url:eq:https://example.test/pricing""#
        )),
        "{html}"
    );
    assert!(html.contains(&format!("/api/v1/sites/{}/top-pages?format=csv", site.id)));

    // The add-filter form folds into one filter parameter.
    let (status, _) = get(
        &ctx,
        &format!("{base}?range=7d&add_field=url&add_op=eq&add_value=%2Fpricing"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, html) = get(&ctx, &format!("{base}?range=7d&filter=url:eq:/pricing")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Page is /pricing"), "{html}");
    assert!(html.contains(r#"aria-label="Remove filter: Page is /pricing""#));

    // Sub-tabs and comparison render.
    let (status, html) = get(
        &ctx,
        &format!("{base}?pages=entry&loc=regions&tech=os&compare=1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Bounce"));
    assert!(html.contains("Pageviews, previous period"));

    // Campaigns list the UTM source.
    let (status, html) = get(&ctx, &format!("{base}/campaigns")).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("newsletter"), "{html}");
}

#[tokio::test]
async fn funnels_create_show_and_delete() {
    let ctx = setup().await;
    let site = add_source(&ctx, "Shop", SourceKind::Web).await;
    let base = format!("/sites/{}/funnels", site.id);
    let (status, html) = get(&ctx, &base).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("None yet."));

    let r = post(
        &ctx,
        &base,
        &[("name", "Checkout"), ("event_0", "pageview")],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("at least two steps"), "{}", r.body);

    let r = post(
        &ctx,
        &base,
        &[
            ("name", "Checkout"),
            ("event_0", "pageview"),
            ("field_0", "url"),
            ("op_0", "eq"),
            ("value_0", "/"),
            ("event_1", "pageview"),
            ("label_1", "Pricing"),
            ("field_1", "url"),
            ("op_1", "eq"),
            ("value_1", "/pricing"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let page = r.location.unwrap();
    assert!(page.starts_with(&format!("{base}/")));
    let (status, html) = get(&ctx, &page).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Checkout"));
    let (_, html) = get(&ctx, &base).await;
    assert!(html.contains("Checkout"));

    let r = post(&ctx, &page, &[]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let (_, html) = get(&ctx, &base).await;
    assert!(html.contains("None yet."));
}

#[tokio::test]
async fn settings_destinations_and_alerts() {
    let ctx = setup().await;
    let site = add_source(&ctx, "Docs", SourceKind::Web).await;
    let settings = format!("/sites/{}/settings", site.id);
    let alerts = format!("/sites/{}/alerts", site.id);

    // Alerts need a destination first.
    let (_, html) = get(&ctx, &alerts).await;
    assert!(html.contains("No notification destinations yet"), "{html}");
    let r = post(
        &ctx,
        &alerts,
        &[
            ("intent", "create"),
            ("kind", "traffic_drop"),
            ("threshold", "40"),
            ("window", "60"),
        ],
    )
    .await;
    assert!(r.body.contains("notification destination"), "{}", r.body);

    // A bad destination is refused with the API's reason.
    let r = post(
        &ctx,
        &settings,
        &[
            ("intent", "channel-add"),
            ("kind", "telegram"),
            ("address", "123"),
            ("secret", ""),
        ],
    )
    .await;
    assert!(r.body.contains("bot token"), "{}", r.body);
    let r = post(
        &ctx,
        &settings,
        &[
            ("intent", "channel-add"),
            ("kind", "telegram"),
            ("address", "-100123"),
            ("secret", "1:abc"),
        ],
    )
    .await;
    assert!(r.body.contains("Destination added."), "{}", r.body);
    assert!(r.body.contains("-100123"));

    let r = post(
        &ctx,
        &alerts,
        &[
            ("intent", "create"),
            ("kind", "traffic_drop"),
            ("threshold", "40"),
            ("window", "60"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let (_, html) = get(&ctx, &alerts).await;
    assert!(html.contains("Traffic drop"));
    assert!(html.contains("pageviews down 40%"), "{html}");

    // Metric, event count and SQL alerts.
    let r = post(
        &ctx,
        &alerts,
        &[
            ("intent", "create"),
            ("kind", "metric_threshold"),
            ("metric", "cpu.usage"),
            ("agg", "max"),
            ("tags", "host=web-1"),
            ("op", "above"),
            ("threshold", "90"),
            ("window", "5"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = post(
        &ctx,
        &alerts,
        &[
            ("intent", "create"),
            ("kind", "event_count"),
            ("event", "signup"),
            ("op", "below"),
            ("threshold", "1"),
            ("window", "60"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = post(
        &ctx,
        &alerts,
        &[
            ("intent", "create"),
            ("kind", "sql_value"),
            ("sql", "SELECT nope FROM nowhere"),
            ("op", "above"),
            ("threshold", "0"),
        ],
    )
    .await;
    assert!(r.body.contains(r#"role="alert""#), "{}", r.body);
    assert!(r.body.contains("sql:"), "bad SQL is refused: {}", r.body);
    let r = post(
        &ctx,
        &alerts,
        &[
            ("intent", "create"),
            ("kind", "metric_threshold"),
            ("metric", "cpu.usage"),
            ("tags", "host"),
            ("threshold", "1"),
        ],
    )
    .await;
    assert!(r.body.contains("key=value"), "{}", r.body);
    let (_, html) = get(&ctx, &format!("{alerts}?new=sql")).await;
    assert!(
        html.contains("max of cpu.usage {host=web-1} over 5 min above 90"),
        "{html}"
    );
    assert!(
        html.contains("&quot;signup&quot; events in 60 min below 1")
            || html.contains("\"signup\" events in 60 min below 1"),
        "{html}"
    );
    assert!(html.contains(r#"name="sql""#), "SQL form: {html}");

    let list = ctx.state.meta.list_analytics_alerts(site.id).await.unwrap();
    let drop = list.iter().find(|a| a.config.threshold == 40.0).unwrap();
    let id = drop.id.to_string();
    let r = post(
        &ctx,
        &alerts,
        &[("intent", "toggle"), ("id", &id), ("enabled", "false")],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let after = ctx.state.meta.list_analytics_alerts(site.id).await.unwrap();
    assert!(!after.iter().find(|a| a.id == drop.id).unwrap().enabled);
    let r = post(&ctx, &alerts, &[("intent", "delete"), ("id", &id)]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let after = ctx.state.meta.list_analytics_alerts(site.id).await.unwrap();
    assert!(after.iter().all(|a| a.id != drop.id));

    // Rename, then deactivate: the source leaves the list.
    let r = post(
        &ctx,
        &settings,
        &[
            ("intent", "general"),
            ("name", "Handbook"),
            ("domain", "docs.example.test"),
        ],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let (_, html) = get(&ctx, r.location.as_deref().unwrap()).await;
    assert!(html.contains("Saved."), "{html}");
    assert!(html.contains(r#"value="Handbook""#));
    assert!(
        html.contains(">Handbook</h1>"),
        "the header shows the new name"
    );
    let r = post(&ctx, &settings, &[("intent", "deactivate")]).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location.as_deref(), Some("/"));
    let (_, html) = get(&ctx, "/").await;
    assert!(!html.contains("Handbook"));
}

#[tokio::test]
async fn other_sources_skip_web_tabs() {
    let ctx = setup().await;
    let source = add_source(&ctx, "Pumps", SourceKind::Http).await;
    let (_, html) = get(&ctx, &format!("/sites/{}", source.id)).await;
    assert!(!html.contains(">Funnels</a>"));
    assert!(html.contains(">Settings</a>"));
    let (status, html) = get(&ctx, &format!("/sites/{}/settings", source.id)).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(!html.contains("Analytics digest"));
}

#[tokio::test]
async fn org_keys_password_and_docs() {
    let ctx = setup().await;
    let (status, html) = get(&ctx, "/keys").await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("No keys yet."));

    let r = post(&ctx, "/keys", &[("intent", "create"), ("name", "cli")]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body.contains("rk_"),
        "the secret is shown once: {}",
        r.body
    );
    assert!(r.body.contains("All sources"));
    let keys = ctx.state.meta.list_api_keys(ctx.org.id).await.unwrap();
    assert_eq!(keys.len(), 1);
    let r = post(
        &ctx,
        "/keys",
        &[("intent", "revoke"), ("id", &keys[0].id.to_string())],
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(
        ctx.state
            .meta
            .list_api_keys(ctx.org.id)
            .await
            .unwrap()
            .is_empty()
    );

    let r = post(
        &ctx,
        "/keys",
        &[
            ("intent", "password"),
            ("current", "x"),
            ("new", "long enough pw"),
            ("confirm", "different pw"),
        ],
    )
    .await;
    assert!(r.body.contains("differ"), "{}", r.body);

    let (status, html) = get(&ctx, "/docs").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r##"href="#installing-the-browser-tracker""##),
        "{html}"
    );
    assert!(html.contains("<h2"));

    // `/sites` itself goes to the list.
    let r = send(
        &ctx,
        Request::get("/sites").body(String::new()).unwrap(),
        Some(Principal::Session),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
}
