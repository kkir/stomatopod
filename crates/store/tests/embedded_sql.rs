use std::{collections::BTreeMap, time::Duration};

use chrono::{TimeZone, Utc};
use ulid::Ulid;

use stomatopod_core::{
    config::EmbeddedConfig,
    domain::{
        event::{DeviceType, Event, EventKind},
        metric::MetricPoint,
    },
    error::StoreError,
    traits::StorageBackend,
};
use stomatopod_store::embedded::EmbeddedBackend;

fn cfg(dir: &tempfile::TempDir) -> EmbeddedConfig {
    EmbeddedConfig {
        data_dir: dir.path().to_path_buf(),
        wal_fsync_interval_ms: 0,
        parquet_flush_rows: 10_000,
        parquet_flush_interval_s: 1,
        allow_ephemeral: true,
        ..Default::default()
    }
}

fn point(source: Ulid, secs: i64, value: f64, host: &str) -> MetricPoint {
    MetricPoint {
        source_id: source,
        name: "cpu.usage".into(),
        timestamp: Utc.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap()
            + chrono::Duration::seconds(secs),
        value,
        tags: BTreeMap::from([("host".to_string(), host.to_string())]),
    }
}

fn event(site_id: Ulid, plan: &str) -> Event {
    let now = Utc::now();
    Event {
        id: Ulid::new(),
        site_id,
        name: "signup".into(),
        kind: EventKind::Custom,
        timestamp: now,
        received_at: now,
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
        properties: Some(serde_json::json!({ "plan": plan })),
    }
}

async fn wait_rows(backend: &EmbeddedBackend, source: Ulid, sql: &str, want: usize) {
    for _ in 0..60 {
        let r = backend.run_sql(source, sql, 100).await.unwrap();
        if r.rows.len() >= want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {want} rows from {sql}");
}

#[tokio::test]
async fn sql_reads_one_sources_metrics_only() {
    let dir = tempfile::tempdir().unwrap();
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let mine = Ulid::new();
    let other = Ulid::new();
    backend
        .ingest_metrics(vec![
            point(mine, 0, 10.0, "a"),
            point(mine, 10, 30.0, "b"),
            point(other, 0, 99.0, "z"),
        ])
        .await
        .unwrap();
    wait_rows(&backend, mine, "SELECT * FROM metrics", 2).await;

    let r = backend
        .run_sql(
            mine,
            "SELECT name, avg(value) AS avg_value, count(*) AS n FROM metrics GROUP BY name",
            100,
        )
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0]["avg_value"], serde_json::json!(20.0));
    assert_eq!(r.rows[0]["n"], serde_json::json!(2));
    let names: Vec<_> = r.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["name", "avg_value", "n"]);
    assert!(!r.truncated);

    // The other source sees only its own point.
    wait_rows(&backend, other, "SELECT * FROM metrics", 1).await;
    let r = backend
        .run_sql(other, "SELECT value FROM metrics", 100)
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0]["value"], serde_json::json!(99.0));

    // A source with no data still has both tables, empty.
    let r = backend
        .run_sql(Ulid::new(), "SELECT count(*) AS n FROM events", 100)
        .await
        .unwrap();
    assert_eq!(r.rows[0]["n"], serde_json::json!(0));
}

#[tokio::test]
async fn sql_truncates_at_row_limit() {
    let dir = tempfile::tempdir().unwrap();
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let source = Ulid::new();
    backend
        .ingest_metrics((0..5).map(|i| point(source, i, i as f64, "a")).collect())
        .await
        .unwrap();
    wait_rows(&backend, source, "SELECT * FROM metrics", 5).await;
    let r = backend
        .run_sql(source, "SELECT value FROM metrics ORDER BY value", 3)
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 3);
    assert!(r.truncated);
    let r = backend
        .run_sql(source, "SELECT value FROM metrics", 5)
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 5);
    assert!(!r.truncated);
}

#[tokio::test]
async fn sql_json_properties_on_events() {
    let dir = tempfile::tempdir().unwrap();
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let source = Ulid::new();
    backend
        .ingest_events(vec![
            event(source, "pro"),
            event(source, "pro"),
            event(source, "free"),
        ])
        .await
        .unwrap();
    wait_rows(&backend, source, "SELECT * FROM events", 3).await;
    let r = backend
        .run_sql(
            source,
            "SELECT json_get_str(properties, 'plan') AS plan, count(*) AS n \
             FROM events GROUP BY 1 ORDER BY n DESC",
            100,
        )
        .await
        .unwrap();
    assert_eq!(r.rows.len(), 2);
    assert_eq!(r.rows[0]["plan"], serde_json::json!("pro"));
    assert_eq!(r.rows[0]["n"], serde_json::json!(2));
}

#[tokio::test]
async fn sql_rejects_writes_and_bad_queries() {
    let dir = tempfile::tempdir().unwrap();
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let source = Ulid::new();
    for sql in [
        "CREATE EXTERNAL TABLE x STORED AS PARQUET LOCATION '/'",
        "CREATE TABLE t AS SELECT 1",
        "INSERT INTO metrics SELECT * FROM metrics",
        "DROP TABLE events",
        "SET datafusion.execution.batch_size = 1",
        "COPY metrics TO '/tmp/out.parquet'",
        "SELECT * FROM no_such_table",
        "SELEC 1",
    ] {
        match backend.run_sql(source, sql, 10).await {
            Err(StoreError::Query(_)) => {}
            other => panic!("{sql} should fail with a query error, got {other:?}"),
        }
    }
}
