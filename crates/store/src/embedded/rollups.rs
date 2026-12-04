//! Metric rollups: per-series 1-minute and 1-hour aggregates, so charts over
//! days or weeks read thousands of rows instead of millions.
//!
//! Each rollup row holds the partial aggregates of one series in one bucket
//! (`value_sum`, `value_count`, `value_min`, `value_max`). Partials combine,
//! so the same bucket may appear in several files and queries just add them
//! up. Layout mirrors raw points:
//! `<data>/rollups-1m/<source>/date=<day>/*.parquet` and `rollups-1h`.
//!
//! How rows get there:
//! 1. **On flush.** Every time the metrics writer flushes raw points it also
//!    writes their partials for each level, so rollups are never behind the
//!    raw data that queries can see.
//! 2. **Compaction.** A background pass merges a partition's many small flush
//!    files into one `c-<ulid>.parquet` file: today's partitions once they
//!    pass [`TODAY_MAX_FILES`], and every closed day (before today, UTC)
//!    until it holds exactly one compacted file. A closed day is rebuilt from
//!    raw points while they exist, which also backfills days that were
//!    written before rollups were turned on and heals any late data. Once
//!    raw points are pruned, the existing rollup files are merged instead.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use arrow::{
    array::{
        Float64Builder, Int64Builder, StringBuilder, StringDictionaryBuilder,
        TimestampMicrosecondBuilder,
    },
    compute::cast,
    datatypes::{DataType, Field, Int32Type, Schema, SchemaRef, TimeUnit},
    record_batch::RecordBatch,
};
use chrono::{DateTime, NaiveDate, Utc};
use datafusion::{
    datasource::listing::{ListingOptions, ListingTable, ListingTableConfig, ListingTableUrl},
    execution::context::{SessionConfig, SessionContext},
};
use futures::StreamExt;
use parquet::{
    arrow::ArrowWriter,
    basic::Compression,
    file::properties::{WriterProperties, WriterVersion},
};
use tracing::{info, warn};
use ulid::Ulid;

use stomatopod_core::domain::metric::MetricPoint;

use super::{metrics::metric_schema, util::ulid_to_str};

/// Directory (under the data dir) that holds raw metric points.
pub const RAW_DIR: &str = "metrics";

/// Merge today's flush files once a partition has more than this many.
pub const TODAY_MAX_FILES: usize = 24;

/// How often the compactor wakes up.
pub const COMPACT_EVERY: Duration = Duration::from_secs(300);

/// Held by the metrics writer while it writes one flush (raw file plus its
/// partials) and by the compactor while it snapshots a partition, so every
/// raw file the compactor sees has its partials in the same snapshot.
pub type FlushLock = Arc<tokio::sync::Mutex<()>>;

/// Prefix of compacted files. A closed day is done when it holds exactly one.
const COMPACTED_PREFIX: &str = "c-";

/// One rollup resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Minute,
    Hour,
}

impl Level {
    pub const ALL: [Level; 2] = [Level::Minute, Level::Hour];

    /// Bucket width in seconds.
    pub fn secs(self) -> u32 {
        match self {
            Level::Minute => 60,
            Level::Hour => 3600,
        }
    }

    /// Directory under the data dir.
    pub fn dir_name(self) -> &'static str {
        match self {
            Level::Minute => "rollups-1m",
            Level::Hour => "rollups-1h",
        }
    }

    /// Table name in SQL (`metrics_1m`, `metrics_1h`).
    pub fn sql_table(self) -> &'static str {
        match self {
            Level::Minute => "metrics_1m",
            Level::Hour => "metrics_1h",
        }
    }

    /// The coarsest level whose buckets divide `bucket_secs` evenly, so every
    /// output bucket is a union of whole rollup buckets.
    pub fn for_bucket(bucket_secs: u32) -> Option<Level> {
        [Level::Hour, Level::Minute]
            .into_iter()
            .find(|l| bucket_secs >= l.secs() && bucket_secs.is_multiple_of(l.secs()))
    }
}

/// Arrow schema for rollup rows. `timestamp` is the bucket start.
pub fn rollup_schema() -> SchemaRef {
    let dict = || DataType::Dictionary(Box::new(DataType::Int32), Box::new(DataType::Utf8));
    Arc::new(Schema::new(vec![
        Field::new("source_id", DataType::Utf8, false),
        Field::new("name", dict(), false),
        Field::new(
            "timestamp",
            DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
            false,
        ),
        Field::new("tags", dict(), false),
        Field::new("value_sum", DataType::Float64, false),
        Field::new("value_count", DataType::Int64, false),
        Field::new("value_min", DataType::Float64, false),
        Field::new("value_max", DataType::Float64, false),
    ]))
}

#[derive(Debug, Clone, Copy)]
struct Agg {
    sum: f64,
    count: i64,
    min: f64,
    max: f64,
}

/// Aggregate raw points into rollup partials for `level`, sorted by series
/// then time.
pub fn rollup_batch(points: &[MetricPoint], level: Level) -> Result<RecordBatch> {
    let step = level.secs() as i64 * 1_000_000;
    // (name, tags json, bucket) → partial. Keyed by the source too, although
    // a flush partition only ever holds one source.
    let mut acc: HashMap<(Ulid, &str, String, i64), Agg> = HashMap::new();
    for p in points {
        let us = p.timestamp.timestamp_micros();
        let bucket = us.div_euclid(step) * step;
        acc.entry((p.source_id, p.name.as_str(), p.tags_json(), bucket))
            .and_modify(|a| {
                a.sum += p.value;
                a.count += 1;
                a.min = a.min.min(p.value);
                a.max = a.max.max(p.value);
            })
            .or_insert(Agg {
                sum: p.value,
                count: 1,
                min: p.value,
                max: p.value,
            });
    }
    let mut rows: Vec<_> = acc.into_iter().collect();
    rows.sort_by(|a, b| (a.0 .1, &a.0 .2, a.0 .3).cmp(&(b.0 .1, &b.0 .2, b.0 .3)));

    let n = rows.len();
    let mut source_b = StringBuilder::with_capacity(n, n * 26);
    let mut name_b: StringDictionaryBuilder<Int32Type> = StringDictionaryBuilder::new();
    let mut ts_b = TimestampMicrosecondBuilder::with_capacity(n).with_timezone("UTC");
    let mut tags_b: StringDictionaryBuilder<Int32Type> = StringDictionaryBuilder::new();
    let mut sum_b = Float64Builder::with_capacity(n);
    let mut count_b = Int64Builder::with_capacity(n);
    let mut min_b = Float64Builder::with_capacity(n);
    let mut max_b = Float64Builder::with_capacity(n);
    let mut buf = [0u8; 26];
    for ((source, name, tags, bucket), a) in &rows {
        source_b.append_value(ulid_to_str(*source, &mut buf));
        name_b.append_value(name);
        ts_b.append_value(*bucket);
        tags_b.append_value(tags);
        sum_b.append_value(a.sum);
        count_b.append_value(a.count);
        min_b.append_value(a.min);
        max_b.append_value(a.max);
    }
    Ok(RecordBatch::try_new(
        rollup_schema(),
        vec![
            Arc::new(source_b.finish()),
            Arc::new(name_b.finish()),
            Arc::new(ts_b.finish()),
            Arc::new(tags_b.finish()),
            Arc::new(sum_b.finish()),
            Arc::new(count_b.finish()),
            Arc::new(min_b.finish()),
            Arc::new(max_b.finish()),
        ],
    )?)
}

fn writer_props() -> WriterProperties {
    WriterProperties::builder()
        .set_writer_version(WriterVersion::PARQUET_2_0)
        .set_compression(Compression::SNAPPY)
        .set_max_row_group_size(100_000)
        .build()
}

fn partition_dir(base: &Path, level: Level, source_id: &str, day: &str) -> PathBuf {
    base.join(level.dir_name())
        .join(source_id)
        .join(format!("date={day}"))
}

/// Write the partials of one raw flush (one source, one day) for every level.
pub async fn write_partials(
    base: &Path,
    source_id: &str,
    day: &str,
    points: &[MetricPoint],
) -> Result<()> {
    for level in Level::ALL {
        let batch = rollup_batch(points, level)?;
        let dir = partition_dir(base, level, source_id, day);
        tokio::fs::create_dir_all(&dir).await?;
        let part_id = Ulid::new().to_string();
        let tmp = dir.join(format!("{part_id}.tmp"));
        let fin = dir.join(format!("{part_id}.parquet"));
        tokio::task::spawn_blocking(move || -> Result<()> {
            let file = std::fs::File::create(&tmp)?;
            let mut w = ArrowWriter::try_new(file, rollup_schema(), Some(writer_props()))?;
            w.write(&batch)?;
            w.close()?;
            std::fs::rename(&tmp, &fin)?;
            Ok(())
        })
        .await??;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Compaction
// ---------------------------------------------------------------------------

async fn parquet_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return out;
    };
    while let Ok(Some(e)) = entries.next_entry().await {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) == Some("parquet") {
            out.push(p);
        }
    }
    out.sort();
    out
}

fn is_compacted(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(COMPACTED_PREFIX))
}

async fn subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return out;
    };
    while let Ok(Some(e)) = entries.next_entry().await {
        if e.file_type().await.is_ok_and(|t| t.is_dir()) {
            out.push((e.file_name().to_string_lossy().to_string(), e.path()));
        }
    }
    out.sort();
    out
}

fn day_of(dir_name: &str) -> Option<NaiveDate> {
    dir_name
        .strip_prefix("date=")
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
}

fn file_url(p: &Path) -> Result<ListingTableUrl> {
    let p = p.canonicalize()?;
    Ok(ListingTableUrl::parse(format!(
        "file://{}",
        p.to_string_lossy()
    ))?)
}

fn listing(urls: Vec<ListingTableUrl>, schema: SchemaRef) -> Result<ListingTable> {
    let options = ListingOptions::new(Arc::new(
        datafusion::datasource::file_format::parquet::ParquetFormat::default(),
    ))
    .with_file_extension(".parquet");
    let config = ListingTableConfig::new_with_multi_paths(urls)
        .with_listing_options(options)
        .with_schema(schema);
    Ok(ListingTable::try_new(config)?)
}

/// Cast a query result to the stored rollup schema (dictionary columns may
/// come back as plain strings and vice versa).
fn conform(batch: &RecordBatch) -> Result<RecordBatch> {
    let schema = rollup_schema();
    let cols = schema
        .fields()
        .iter()
        .zip(batch.columns())
        .map(|(f, c)| cast(c, f.data_type()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(RecordBatch::try_new(schema, cols)?)
}

/// Run `sql` against a context holding the table `src` and stream the result
/// into `<dir>/c-<ulid>.parquet`. Returns the written path, or `None` when
/// the result was empty.
async fn write_compacted(ctx: SessionContext, sql: &str, dir: &Path) -> Result<Option<PathBuf>> {
    let df = ctx.sql(sql).await?;
    let mut stream = df.execute_stream().await?;
    let id = Ulid::new().to_string();
    let tmp = dir.join(format!("{COMPACTED_PREFIX}{id}.tmp"));
    let fin = dir.join(format!("{COMPACTED_PREFIX}{id}.parquet"));
    let file = std::fs::File::create(&tmp)?;
    let mut w = ArrowWriter::try_new(file, rollup_schema(), Some(writer_props()))?;
    let mut rows = 0usize;
    while let Some(batch) = stream.next().await {
        let batch = conform(&batch?)?;
        rows += batch.num_rows();
        w.write(&batch)?;
    }
    w.close()?;
    if rows == 0 {
        let _ = std::fs::remove_file(&tmp);
        return Ok(None);
    }
    std::fs::rename(&tmp, &fin)?;
    Ok(Some(fin))
}

const MERGE_SQL: &str = r#"
    SELECT source_id, name, "timestamp", tags,
           SUM(value_sum) AS value_sum,
           CAST(SUM(value_count) AS BIGINT) AS value_count,
           MIN(value_min) AS value_min,
           MAX(value_max) AS value_max
    FROM src
    GROUP BY source_id, name, "timestamp", tags
    ORDER BY name, tags, "timestamp"
"#;

fn rebuild_sql(level: Level) -> String {
    format!(
        r#"
        SELECT source_id, name,
               date_bin(INTERVAL '{secs} seconds', "timestamp", TIMESTAMP '1970-01-01T00:00:00Z') AS "timestamp",
               tags,
               SUM(value) AS value_sum,
               CAST(COUNT(value) AS BIGINT) AS value_count,
               MIN(value) AS value_min,
               MAX(value) AS value_max
        FROM src
        GROUP BY source_id, name, 3, tags
        ORDER BY name, tags, 3
        "#,
        secs = level.secs()
    )
}

fn context() -> SessionContext {
    SessionContext::new_with_config(SessionConfig::new().with_target_partitions(1))
}

/// Replace `inputs` with one compacted file built by `sql` over `table`.
async fn replace(dir: &Path, table: ListingTable, sql: &str, inputs: &[PathBuf]) -> Result<()> {
    let ctx = context();
    ctx.register_table("src", Arc::new(table))?;
    tokio::fs::create_dir_all(dir).await?;
    write_compacted(ctx, sql, dir).await?;
    // The new file is in place before the old ones go, so a concurrent read
    // may briefly double count, never miss data.
    for p in inputs {
        if let Err(e) = tokio::fs::remove_file(p).await {
            warn!(path = %p.display(), error = %e, "rollup compaction: could not remove input");
        }
    }
    Ok(())
}

/// What one pass did, for logs and tests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CompactStats {
    /// Closed days rebuilt from raw points.
    pub rebuilt: u32,
    /// Partitions whose rollup files were merged.
    pub merged: u32,
}

/// One compaction pass over every source and level. `today` is the UTC day
/// still being written; earlier days are closed.
pub async fn compact(base: &Path, today: NaiveDate, lock: &FlushLock) -> Result<CompactStats> {
    let mut stats = CompactStats::default();
    // Every source that has raw points or rollups.
    let mut sources: Vec<String> = subdirs(&base.join(RAW_DIR))
        .await
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    for level in Level::ALL {
        for (n, _) in subdirs(&base.join(level.dir_name())).await {
            if !sources.contains(&n) {
                sources.push(n);
            }
        }
    }

    for source in &sources {
        // Days seen in raw or in any rollup level.
        let mut days: Vec<String> = Vec::new();
        for root in std::iter::once(RAW_DIR).chain(Level::ALL.iter().map(|l| l.dir_name())) {
            for (n, _) in subdirs(&base.join(root).join(source)).await {
                if day_of(&n).is_some() && !days.contains(&n) {
                    days.push(n);
                }
            }
        }
        for day_dir in &days {
            let day = day_of(day_dir).expect("filtered above");
            let raw_dir = base.join(RAW_DIR).join(source).join(day_dir);
            for level in Level::ALL {
                let dir = base.join(level.dir_name()).join(source).join(day_dir);
                let (raw_files, files) = {
                    let _guard = lock.lock().await;
                    (parquet_files(&raw_dir).await, parquet_files(&dir).await)
                };
                let result = if day < today {
                    if files.len() == 1 && is_compacted(&files[0]) {
                        continue;
                    }
                    if !raw_files.is_empty() {
                        let urls = raw_files
                            .iter()
                            .map(|p| file_url(p))
                            .collect::<Result<_>>()?;
                        let table = listing(urls, metric_schema())?;
                        let r = replace(&dir, table, &rebuild_sql(level), &files).await;
                        stats.rebuilt += 1;
                        r
                    } else if !files.is_empty() {
                        let urls = files.iter().map(|p| file_url(p)).collect::<Result<_>>()?;
                        let table = listing(urls, rollup_schema())?;
                        let r = replace(&dir, table, MERGE_SQL, &files).await;
                        stats.merged += 1;
                        r
                    } else {
                        continue;
                    }
                } else if files.len() > TODAY_MAX_FILES {
                    let urls = files.iter().map(|p| file_url(p)).collect::<Result<_>>()?;
                    let table = listing(urls, rollup_schema())?;
                    let r = replace(&dir, table, MERGE_SQL, &files).await;
                    stats.merged += 1;
                    r
                } else {
                    continue;
                };
                if let Err(e) = result {
                    warn!(source, day = %day, level = ?level, error = %e, "rollup compaction failed");
                }
            }
        }
    }
    Ok(stats)
}

/// Background loop: compact shortly after start (which also backfills older
/// days), then every [`COMPACT_EVERY`].
pub async fn run_compactor(base: PathBuf, lock: FlushLock) {
    let first = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut ticker = tokio::time::interval_at(first, COMPACT_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticker.tick().await;
        match compact(&base, Utc::now().date_naive(), &lock).await {
            Ok(s) if s.rebuilt + s.merged > 0 => {
                info!(
                    rebuilt = s.rebuilt,
                    merged = s.merged,
                    "metric rollups compacted"
                );
            }
            Ok(_) => {}
            Err(e) => warn!("metric rollup compaction failed: {e}"),
        }
    }
}

/// Bucket start (UTC) of `t` at `level`.
pub fn floor(t: DateTime<Utc>, level: Level) -> DateTime<Utc> {
    let step = level.secs() as i64 * 1_000_000;
    let us = t.timestamp_micros().div_euclid(step) * step;
    DateTime::from_timestamp_micros(us).unwrap_or(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::collections::BTreeMap;

    fn pt(secs: i64, v: f64, host: &str) -> MetricPoint {
        MetricPoint {
            source_id: Ulid::nil(),
            name: "cpu".into(),
            timestamp: Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap()
                + chrono::Duration::seconds(secs),
            value: v,
            tags: BTreeMap::from([("host".to_string(), host.to_string())]),
        }
    }

    #[test]
    fn levels_divide_buckets() {
        assert_eq!(Level::for_bucket(30), None);
        assert_eq!(Level::for_bucket(60), Some(Level::Minute));
        assert_eq!(Level::for_bucket(300), Some(Level::Minute));
        assert_eq!(Level::for_bucket(90), None);
        assert_eq!(Level::for_bucket(3600), Some(Level::Hour));
        assert_eq!(Level::for_bucket(86_400), Some(Level::Hour));
        assert_eq!(Level::for_bucket(5400), Some(Level::Minute));
    }

    #[test]
    fn partials_per_series_and_bucket() {
        let pts = vec![
            pt(0, 1.0, "a"),
            pt(30, 3.0, "a"),
            pt(61, 5.0, "a"),
            pt(5, 10.0, "b"),
        ];
        let b = rollup_batch(&pts, Level::Minute).unwrap();
        assert_eq!(b.num_rows(), 3);
        let b = rollup_batch(&pts, Level::Hour).unwrap();
        assert_eq!(b.num_rows(), 2);
        let sums = b
            .column_by_name("value_sum")
            .unwrap()
            .as_any()
            .downcast_ref::<arrow::array::Float64Array>()
            .unwrap();
        // Sorted by tags: host=a first.
        assert_eq!(sums.value(0), 9.0);
        assert_eq!(sums.value(1), 10.0);
    }

    #[test]
    fn floors_to_bucket() {
        let t = Utc.with_ymd_and_hms(2026, 12, 1, 10, 42, 17).unwrap();
        assert_eq!(
            floor(t, Level::Hour),
            Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap()
        );
        assert_eq!(
            floor(t, Level::Minute),
            Utc.with_ymd_and_hms(2026, 12, 1, 10, 42, 0).unwrap()
        );
    }
}
