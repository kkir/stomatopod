use std::{collections::BTreeMap, time::Duration};

use chrono::{DateTime, TimeZone, Utc};
use ulid::Ulid;

use stomatopod_core::{
    config::EmbeddedConfig,
    domain::metric::MetricPoint,
    query::{
        metrics::{MetricAgg, MetricSeriesQuery, TagFilter},
        pageviews::TimeRange,
    },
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

fn base() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap()
}

fn point(source: Ulid, name: &str, secs: i64, value: f64, tags: &[(&str, &str)]) -> MetricPoint {
    MetricPoint {
        source_id: source,
        name: name.into(),
        timestamp: base() + chrono::Duration::seconds(secs),
        value,
        tags: tags
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn range() -> TimeRange {
    TimeRange {
        start: base() - chrono::Duration::hours(1),
        end: base() + chrono::Duration::hours(1),
    }
}

fn query(source: Ulid, agg: MetricAgg) -> MetricSeriesQuery {
    MetricSeriesQuery {
        source_id: source,
        name: "cpu.usage".into(),
        range: range(),
        bucket_secs: 60,
        agg,
        group_by: None,
        tag_filters: vec![],
    }
}

/// Seed two hosts over two one-minute buckets and wait for the flush.
async fn seeded() -> (tempfile::TempDir, EmbeddedBackend, Ulid) {
    let dir = tempfile::tempdir().unwrap();
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let source = Ulid::new();
    backend
        .ingest_metrics(vec![
            point(source, "cpu.usage", 0, 10.0, &[("host", "a")]),
            point(source, "cpu.usage", 30, 20.0, &[("host", "a")]),
            point(source, "cpu.usage", 10, 40.0, &[("host", "b")]),
            point(source, "cpu.usage", 70, 30.0, &[("host", "a")]),
            point(source, "cpu.usage", 80, 50.0, &[("host", "b")]),
            point(
                source,
                "mem.used",
                0,
                1.0,
                &[("host", "a"), ("region", "eu")],
            ),
        ])
        .await
        .unwrap();
    // Flush interval is 1s; wait until the data is queryable.
    for _ in 0..50 {
        let r = backend
            .query_metric_series(&query(source, MetricAgg::Count))
            .await
            .unwrap();
        if r.series.iter().map(|s| s.points.len()).sum::<usize>() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    (dir, backend, source)
}

#[tokio::test]
async fn metric_series_aggregates_per_bucket() {
    let (_dir, backend, source) = seeded().await;

    let avg = backend
        .query_metric_series(&query(source, MetricAgg::Avg))
        .await
        .unwrap();
    assert_eq!(avg.series.len(), 1);
    let pts = &avg.series[0].points;
    assert_eq!(pts.len(), 2, "two one-minute buckets: {pts:?}");
    assert_eq!(pts[0].ts, base());
    assert!((pts[0].value - (10.0 + 20.0 + 40.0) / 3.0).abs() < 1e-9);
    assert!((pts[1].value - 40.0).abs() < 1e-9);

    let max = backend
        .query_metric_series(&query(source, MetricAgg::Max))
        .await
        .unwrap();
    assert_eq!(max.series[0].points[0].value, 40.0);
    let count = backend
        .query_metric_series(&query(source, MetricAgg::Count))
        .await
        .unwrap();
    assert_eq!(count.series[0].points[0].value, 3.0);
}

#[tokio::test]
async fn metric_series_group_by_and_filter_tags() {
    let (_dir, backend, source) = seeded().await;

    let mut q = query(source, MetricAgg::Sum);
    q.group_by = Some("host".into());
    let grouped = backend.query_metric_series(&q).await.unwrap();
    let groups: Vec<_> = grouped.series.iter().map(|s| s.group.clone()).collect();
    assert_eq!(groups, vec![Some("a".to_string()), Some("b".to_string())]);
    assert_eq!(grouped.series[0].points[0].value, 30.0);
    assert_eq!(grouped.series[1].points[1].value, 50.0);

    let mut q = query(source, MetricAgg::Sum);
    q.tag_filters = vec![TagFilter {
        key: "host".into(),
        value: "b".into(),
    }];
    let filtered = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(filtered.series.len(), 1);
    let values: Vec<f64> = filtered.series[0].points.iter().map(|p| p.value).collect();
    assert_eq!(values, vec![40.0, 50.0]);
}

#[tokio::test]
async fn metric_catalog_lists_names_and_tag_keys() {
    let (_dir, backend, source) = seeded().await;
    let list = backend.list_metrics(source, &range()).await.unwrap();
    let names: Vec<_> = list.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, vec!["cpu.usage", "mem.used"]);
    assert_eq!(list[0].points, 5);
    assert_eq!(list[0].tag_keys, vec!["host".to_string()]);
    assert_eq!(
        list[1].tag_keys,
        vec!["host".to_string(), "region".to_string()]
    );
    assert_eq!(list[0].first_seen, base());
}

#[tokio::test]
async fn unknown_source_and_metric_return_empty() {
    let (_dir, backend, source) = seeded().await;
    let empty = backend
        .query_metric_series(&query(Ulid::new(), MetricAgg::Avg))
        .await
        .unwrap();
    assert!(empty.series.is_empty());
    let mut q = query(source, MetricAgg::Avg);
    q.name = "does.not.exist".into();
    assert!(backend
        .query_metric_series(&q)
        .await
        .unwrap()
        .series
        .is_empty());
    // Invalid names are rejected before reaching SQL.
    q.name = "x' OR '1'='1".into();
    assert!(backend.query_metric_series(&q).await.is_err());
}

#[tokio::test]
async fn metrics_survive_restart_via_wal() {
    let dir = tempfile::tempdir().unwrap();
    let source = Ulid::new();
    {
        // Long flush interval: the points only live in the WAL when we drop.
        let mut c = cfg(&dir);
        c.parquet_flush_interval_s = 3600;
        let backend = EmbeddedBackend::open(&c).await.unwrap();
        backend
            .ingest_metrics(vec![point(source, "cpu.usage", 0, 7.0, &[])])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let mut found = false;
    for _ in 0..50 {
        let r = backend
            .query_metric_series(&query(source, MetricAgg::Sum))
            .await
            .unwrap();
        if let Some(s) = r.series.first() {
            assert_eq!(s.points[0].value, 7.0);
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(found, "WAL replay should restore unflushed metric points");
}

#[tokio::test]
async fn prune_drops_old_metric_partitions() {
    let (_dir, backend, source) = seeded().await;
    let removed = backend
        .prune_events_before(base() + chrono::Duration::days(1))
        .await
        .unwrap();
    assert!(removed >= 1);
    assert!(backend
        .list_metrics(source, &range())
        .await
        .unwrap()
        .is_empty());
}

/// Files in one partition directory.
fn parquet_names(dir: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.ends_with(".parquet"))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

#[tokio::test]
async fn coarse_buckets_read_rollups() {
    let (_dir, backend, source) = seeded().await;

    // One-minute buckets come from the 1m rollup, with the same numbers.
    let avg = backend
        .query_metric_series(&query(source, MetricAgg::Avg))
        .await
        .unwrap();
    assert_eq!(avg.resolution_secs, 60);
    assert!((avg.series[0].points[0].value - 70.0 / 3.0).abs() < 1e-9);

    // Hour buckets read the 1h rollup.
    let mut q = query(source, MetricAgg::Sum);
    q.bucket_secs = 3600;
    let hourly = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(hourly.resolution_secs, 3600);
    assert_eq!(hourly.series[0].points.len(), 1);
    assert_eq!(hourly.series[0].points[0].value, 150.0);
    let mut q = query(source, MetricAgg::Min);
    q.bucket_secs = 3600;
    q.group_by = Some("host".into());
    let mins = backend.query_metric_series(&q).await.unwrap();
    let mins: Vec<f64> = mins.series.iter().map(|s| s.points[0].value).collect();
    assert_eq!(mins, vec![10.0, 40.0]);

    // Buckets that don't divide into minutes read raw points.
    let mut q = query(source, MetricAgg::Count);
    q.bucket_secs = 30;
    let raw = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(raw.resolution_secs, 0);
    let total: f64 = raw.series[0].points.iter().map(|p| p.value).sum();
    assert_eq!(total, 5.0);
}

#[tokio::test]
async fn zero_bucket_is_one_value_for_the_range() {
    let (_dir, backend, source) = seeded().await;
    let mut q = query(source, MetricAgg::Max);
    q.bucket_secs = 0;
    q.range = TimeRange {
        start: base() + chrono::Duration::seconds(20),
        end: base() + chrono::Duration::seconds(75),
    };
    let r = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(r.resolution_secs, 0);
    assert_eq!(r.series[0].points.len(), 1);
    assert_eq!(r.series[0].points[0].ts, q.range.start);
    // Points at 30s (20), 70s (30); the 10s and 80s points fall outside.
    assert_eq!(r.series[0].points[0].value, 30.0);
}

#[tokio::test]
async fn compaction_merges_closed_days_and_outlives_raw() {
    let (dir, backend, source) = seeded().await;
    // A second flush for the same day: more partial files.
    backend
        .ingest_metrics(vec![point(
            source,
            "cpu.usage",
            120,
            60.0,
            &[("host", "a")],
        )])
        .await
        .unwrap();
    let day = dir
        .path()
        .join("rollups-1m")
        .join(source.to_string())
        .join("date=2026-11-30");
    for _ in 0..50 {
        if parquet_names(&day).len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(parquet_names(&day).len() >= 2);

    let mut q = query(source, MetricAgg::Sum);
    q.bucket_secs = 3600;
    let before = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(before.series[0].points[0].value, 210.0);

    // The day is closed: rebuild it from raw into one compacted file.
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    let stats =
        stomatopod_store::embedded::rollups::compact(dir.path(), today, &backend.flush_lock)
            .await
            .unwrap();
    assert_eq!(stats.rebuilt, 2, "one per level");
    let files = parquet_names(&day);
    assert_eq!(files.len(), 1);
    assert!(files[0].starts_with("c-"));
    let after = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(after.series, before.series);

    // A second pass has nothing to do.
    let again =
        stomatopod_store::embedded::rollups::compact(dir.path(), today, &backend.flush_lock)
            .await
            .unwrap();
    assert_eq!(again.rebuilt + again.merged, 0);

    // Raw points go; hourly charts still work from the rollup.
    backend
        .prune_raw_metrics_before(base() + chrono::Duration::days(1))
        .await
        .unwrap();
    let rolled = backend.query_metric_series(&q).await.unwrap();
    assert_eq!(rolled.series, before.series);
    let mut raw_q = query(source, MetricAgg::Sum);
    raw_q.bucket_secs = 30;
    assert!(backend
        .query_metric_series(&raw_q)
        .await
        .unwrap()
        .series
        .is_empty());
    // Long-range catalog reads the hourly rollup too.
    let long = TimeRange {
        start: base() - chrono::Duration::days(7),
        end: base() + chrono::Duration::days(1),
    };
    let list = backend.list_metrics(source, &long).await.unwrap();
    assert_eq!(list[0].name, "cpu.usage");
    assert_eq!(list[0].points, 6);
}

#[tokio::test]
async fn sql_sees_rollup_tables() {
    let (_dir, backend, source) = seeded().await;
    let r = backend
        .run_sql(
            source,
            "SELECT CAST(SUM(value_count) AS BIGINT) AS n, MAX(value_max) AS mx FROM metrics_1h WHERE name = 'cpu.usage'",
            10,
        )
        .await
        .unwrap();
    assert_eq!(r.rows[0]["n"], serde_json::json!(5));
    assert_eq!(r.rows[0]["mx"], serde_json::json!(50.0));
}

/// A flush that cannot write its Parquet file (disk full, I/O error) used to
/// drop the drained points and then reclaim their WAL segments, losing them
/// for good. They must stay buffered and land once writes work again.
#[tokio::test]
async fn failed_flush_keeps_points_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let backend = EmbeddedBackend::open(&cfg(&dir)).await.unwrap();
    let source = Ulid::new();
    // A plain file where the source's directory belongs makes every write fail.
    let blocker = dir.path().join("metrics").join(source.to_string());
    std::fs::write(&blocker, b"").unwrap();

    backend
        .ingest_metrics(vec![point(source, "cpu.usage", 0, 10.0, &[("host", "a")])])
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;

    std::fs::remove_file(&blocker).unwrap();
    let mut total = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let r = backend
            .query_metric_series(&query(source, MetricAgg::Count))
            .await
            .unwrap();
        total = r
            .series
            .iter()
            .flat_map(|s| &s.points)
            .map(|p| p.value as u64)
            .sum();
        if total > 0 {
            break;
        }
    }
    assert_eq!(total, 1, "the point written after the failure is readable");
}
