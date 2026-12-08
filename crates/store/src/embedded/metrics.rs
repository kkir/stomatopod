//! Metric points: WAL → in-memory buffer → Parquet, queried with DataFusion.
//!
//! Layout mirrors events but lives in its own directories so the two streams
//! never mix: `<data>/wal-metrics/` and `<data>/metrics/<source>/date=<day>/`.
//! Each source gets its own DataFusion table, `metrics_<source_id>`.
//!
//! Tags are stored as a canonical JSON string (sorted keys). Queries group by
//! that string in SQL, then filter and re-group by tag value in Rust. Series
//! cardinality per metric is small next to row counts, so the SQL pass does
//! the heavy lifting and the Rust pass stays cheap.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use arrow::{
    array::{
        Array, Float64Array, Float64Builder, Int64Array, StringArray, StringBuilder,
        StringDictionaryBuilder, TimestampMicrosecondBuilder,
    },
    compute::cast,
    datatypes::{DataType, Field, Int32Type, Schema, SchemaRef, TimeUnit},
    record_batch::RecordBatch,
};
use chrono::{DateTime, Utc};
use datafusion::{
    datasource::listing::{ListingOptions, ListingTable, ListingTableConfig, ListingTableUrl},
    execution::context::{SessionConfig, SessionContext},
};
use parking_lot::RwLock;
use parquet::{
    arrow::ArrowWriter,
    basic::Compression,
    file::properties::{WriterProperties, WriterVersion},
};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use ulid::Ulid;

use stomatopod_core::{
    domain::metric::{validate_metric_name, MetricPoint},
    error::StoreError,
    query::{
        metrics::{
            MetricAgg, MetricInfo, MetricPointValue, MetricSeries, MetricSeriesQuery,
            MetricSeriesResult,
        },
        pageviews::TimeRange,
    },
};

use super::{
    buffer::Buffer,
    rollups::{self, rollup_schema, Level},
    util::ulid_to_str,
    wal::MetricsWal,
};

pub type MetricBuffer = Buffer<MetricPoint>;

/// Arrow schema for stored metric points. Column order must match
/// [`points_to_record_batch`].
pub fn metric_schema() -> SchemaRef {
    let dict = || DataType::Dictionary(Box::new(DataType::Int32), Box::new(DataType::Utf8));
    Arc::new(Schema::new(vec![
        Field::new("source_id", DataType::Utf8, false),
        Field::new("name", dict(), false),
        Field::new(
            "timestamp",
            DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
            false,
        ),
        Field::new("value", DataType::Float64, false),
        Field::new("tags", dict(), false),
    ]))
}

#[doc(hidden)]
pub fn points_to_record_batch(points: &[MetricPoint]) -> Result<RecordBatch> {
    let n = points.len();
    let mut source_b = StringBuilder::with_capacity(n, n * 26);
    let mut name_b: StringDictionaryBuilder<Int32Type> = StringDictionaryBuilder::new();
    let mut ts_b = TimestampMicrosecondBuilder::with_capacity(n).with_timezone("UTC");
    let mut value_b = Float64Builder::with_capacity(n);
    let mut tags_b: StringDictionaryBuilder<Int32Type> = StringDictionaryBuilder::new();
    let mut buf = [0u8; 26];
    for p in points {
        source_b.append_value(ulid_to_str(p.source_id, &mut buf));
        name_b.append_value(&p.name);
        ts_b.append_value(p.timestamp.timestamp_micros());
        value_b.append_value(p.value);
        tags_b.append_value(p.tags_json());
    }
    Ok(RecordBatch::try_new(
        metric_schema(),
        vec![
            Arc::new(source_b.finish()),
            Arc::new(name_b.finish()),
            Arc::new(ts_b.finish()),
            Arc::new(value_b.finish()),
            Arc::new(tags_b.finish()),
        ],
    )?)
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

pub struct MetricsWriter {
    /// The storage data dir; raw points go to `<base>/metrics`.
    base: PathBuf,
    flush_rows: usize,
    flush_interval_s: u64,
    /// Also write 1-minute and 1-hour rollup partials on every flush.
    rollups: bool,
    lock: rollups::FlushLock,
}

impl MetricsWriter {
    pub fn new(
        base: PathBuf,
        flush_rows: usize,
        flush_interval_s: u64,
        rollups: bool,
        lock: rollups::FlushLock,
    ) -> Self {
        Self {
            base,
            flush_rows,
            flush_interval_s,
            rollups,
            lock,
        }
    }

    pub async fn run(
        self,
        mut rx: mpsc::Receiver<Vec<MetricPoint>>,
        buffer: Arc<MetricBuffer>,
        wal: Arc<MetricsWal>,
        reader: Arc<MetricsReader>,
    ) {
        let mut interval = tokio::time::interval(Duration::from_secs(self.flush_interval_s));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_fsync = Instant::now();

        loop {
            tokio::select! {
                Some(points) = rx.recv() => {
                    let n = points.len();
                    // Keep the buffer under its cap: flush before accepting.
                    while !buffer.is_empty() && buffer.len() + n > buffer.capacity() {
                        let before = buffer.len();
                        self.flush(&buffer, &reader, &wal).await;
                        if buffer.len() >= before {
                            warn!("metric buffer did not shrink after flush; retrying");
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                    // WAL first for durability, then the buffer.
                    if let Err(e) = wal.append(&points) {
                        error!("metrics WAL append error: {e}");
                    }
                    if last_fsync.elapsed() >= wal.fsync_interval() {
                        if let Err(e) = wal.fsync() {
                            error!("metrics WAL fsync error: {e}");
                        }
                        last_fsync = Instant::now();
                    }
                    buffer.push_batch(points);
                    if buffer.is_above_threshold() {
                        self.flush(&buffer, &reader, &wal).await;
                    }
                }
                _ = interval.tick() => {
                    if !buffer.is_empty() {
                        self.flush(&buffer, &reader, &wal).await;
                    }
                }
                else => break,
            }
        }
    }

    async fn flush(&self, buffer: &MetricBuffer, reader: &MetricsReader, wal: &MetricsWal) {
        let points = buffer.drain(self.flush_rows.max(1));
        if points.is_empty() {
            return;
        }
        let mut by_partition: HashMap<(Ulid, String), Vec<MetricPoint>> = HashMap::new();
        for p in points {
            let day = p.timestamp.format("%Y-%m-%d").to_string();
            by_partition.entry((p.source_id, day)).or_default().push(p);
        }
        // Points whose raw file could not be written go back into the buffer,
        // so they are retried on the next flush and their WAL is kept.
        let mut failed: Vec<MetricPoint> = Vec::new();
        for ((source_id, day), mut part) in by_partition {
            // Sort by series then time: better compression and pruning.
            part.sort_by(|a, b| {
                (a.name.as_str(), &a.tags, a.timestamp).cmp(&(
                    b.name.as_str(),
                    &b.tags,
                    b.timestamp,
                ))
            });
            let source = source_id.to_string();
            if let Err(e) = self.write_partition(&source, &day, &part, reader).await {
                error!(
                    "metrics Parquet write error for {source}/{day}: {e}; keeping {} points to retry",
                    part.len()
                );
                failed.extend(part);
            }
        }
        if !failed.is_empty() {
            buffer.push_batch(failed);
            return;
        }
        if buffer.is_empty() {
            if let Err(e) = wal.reclaim_sealed() {
                error!("metrics WAL reclaim error: {e}");
            }
        }
    }

    async fn write_partition(
        &self,
        source_id: &str,
        day: &str,
        points: &[MetricPoint],
        reader: &MetricsReader,
    ) -> Result<()> {
        // Hive-style `date=` directory so DataFusion's listing table descends.
        let dir = self
            .base
            .join(rollups::RAW_DIR)
            .join(source_id)
            .join(format!("date={day}"));
        tokio::fs::create_dir_all(&dir).await?;
        let part_id = Ulid::new().to_string();
        let tmp_path = dir.join(format!("{part_id}.tmp"));
        let final_path = dir.join(format!("{part_id}.parquet"));
        let batch = match points_to_record_batch(points) {
            Ok(b) => b,
            Err(e) => {
                // Deterministic: retrying the same points cannot help.
                error!(
                    "dropping {} metric points for {source_id}/{day}: cannot build batch: {e}",
                    points.len()
                );
                return Ok(());
            }
        };
        let _guard = self.lock.lock().await;
        let props = WriterProperties::builder()
            .set_writer_version(WriterVersion::PARQUET_2_0)
            .set_compression(Compression::SNAPPY)
            .set_max_row_group_size(100_000)
            .build();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let result = (|| -> Result<()> {
                let file = std::fs::File::create(&tmp_path)?;
                let mut writer = ArrowWriter::try_new(file, metric_schema(), Some(props))?;
                writer.write(&batch)?;
                writer.close()?;
                std::fs::rename(&tmp_path, &final_path)?;
                Ok(())
            })();
            if result.is_err() {
                let _ = std::fs::remove_file(&tmp_path);
            }
            result
        })
        .await??;
        // The raw points are stored from here on: later failures are logged,
        // not returned, so the caller does not write them a second time.
        // Partials after raw: a crash in between leaves rollups short, and the
        // day's compaction rebuilds them from raw.
        if self.rollups {
            if let Err(e) = rollups::write_partials(&self.base, source_id, day, points).await {
                error!("metric rollup partials for {source_id}/{day} not written: {e}");
            }
        }
        if let Err(e) = reader.ensure_registered(source_id).await {
            error!("could not register metric tables for {source_id}: {e}");
        }
        info!(
            "Flushed {} metric points → metrics/{source_id}/{day}/{part_id}.parquet",
            points.len()
        );
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Reader
// ---------------------------------------------------------------------------

/// Which stored table a query reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tier {
    Raw,
    Rollup(Level),
}

impl Tier {
    const ALL: [Tier; 3] = [
        Tier::Raw,
        Tier::Rollup(Level::Minute),
        Tier::Rollup(Level::Hour),
    ];

    fn dir_name(self) -> &'static str {
        match self {
            Tier::Raw => rollups::RAW_DIR,
            Tier::Rollup(l) => l.dir_name(),
        }
    }

    fn schema(self) -> SchemaRef {
        match self {
            Tier::Raw => metric_schema(),
            Tier::Rollup(_) => rollup_schema(),
        }
    }

    fn table(self, source_id: &str) -> String {
        let id = source_id.replace('-', "_");
        match self {
            Tier::Raw => format!("metrics_{id}"),
            Tier::Rollup(Level::Minute) => format!("metrics_1m_{id}"),
            Tier::Rollup(Level::Hour) => format!("metrics_1h_{id}"),
        }
    }
}

pub struct MetricsReader {
    ctx: SessionContext,
    /// The storage data dir (raw points in `metrics/`, rollups beside it).
    base: PathBuf,
    /// Read rollups for coarse buckets.
    rollups: bool,
    registered: RwLock<HashSet<(Tier, String)>>,
}

/// Single-quote a SQL string literal. Names are validated before they get
/// here; this is defence in depth.
fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Aggregates for one (bucket, tag set) group, combinable across groups.
#[derive(Debug, Clone, Copy)]
struct Partial {
    sum: f64,
    count: i64,
    min: f64,
    max: f64,
}

impl Partial {
    fn merge(&mut self, o: &Partial) {
        self.sum += o.sum;
        self.count += o.count;
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
    }

    fn value(&self, agg: MetricAgg) -> f64 {
        match agg {
            MetricAgg::Avg => {
                if self.count == 0 {
                    0.0
                } else {
                    self.sum / self.count as f64
                }
            }
            MetricAgg::Sum => self.sum,
            MetricAgg::Min => self.min,
            MetricAgg::Max => self.max,
            MetricAgg::Count => self.count as f64,
        }
    }
}

/// Timestamp column (any unit) → microseconds since the epoch.
fn ts_micros(col: &dyn Array) -> Result<Int64Array, StoreError> {
    let micros = match col.data_type() {
        DataType::Timestamp(TimeUnit::Microsecond, _) => {
            cast(col, &DataType::Int64).map_err(StoreError::query)?
        }
        DataType::Timestamp(TimeUnit::Nanosecond, _) => {
            let ns = cast(col, &DataType::Int64).map_err(StoreError::query)?;
            let ns = ns.as_any().downcast_ref::<Int64Array>().unwrap();
            Arc::new(ns.unary::<_, arrow::datatypes::Int64Type>(|v| v / 1_000))
        }
        DataType::Timestamp(TimeUnit::Millisecond, _) => {
            let ms = cast(col, &DataType::Int64).map_err(StoreError::query)?;
            let ms = ms.as_any().downcast_ref::<Int64Array>().unwrap();
            Arc::new(ms.unary::<_, arrow::datatypes::Int64Type>(|v| v * 1_000))
        }
        other => {
            return Err(StoreError::query(format!(
                "unexpected timestamp type {other:?}"
            )))
        }
    };
    Ok(micros
        .as_any()
        .downcast_ref::<Int64Array>()
        .expect("cast to Int64")
        .clone())
}

fn string_col(batch: &RecordBatch, name: &str) -> Result<StringArray, StoreError> {
    let col = batch
        .column_by_name(name)
        .ok_or_else(|| StoreError::query(format!("missing column {name}")))?;
    let s = cast(col, &DataType::Utf8).map_err(StoreError::query)?;
    Ok(s.as_any().downcast_ref::<StringArray>().unwrap().clone())
}

fn f64_col(batch: &RecordBatch, name: &str) -> Result<Float64Array, StoreError> {
    let col = batch
        .column_by_name(name)
        .ok_or_else(|| StoreError::query(format!("missing column {name}")))?;
    let f = cast(col, &DataType::Float64).map_err(StoreError::query)?;
    Ok(f.as_any().downcast_ref::<Float64Array>().unwrap().clone())
}

fn i64_col(batch: &RecordBatch, name: &str) -> Result<Int64Array, StoreError> {
    let col = batch
        .column_by_name(name)
        .ok_or_else(|| StoreError::query(format!("missing column {name}")))?;
    let i = cast(col, &DataType::Int64).map_err(StoreError::query)?;
    Ok(i.as_any().downcast_ref::<Int64Array>().unwrap().clone())
}

fn from_micros(us: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(us).unwrap_or_default()
}

impl MetricsReader {
    pub async fn new(base: PathBuf, rollups: bool) -> Result<Self> {
        let ctx = SessionContext::new_with_config(SessionConfig::new().with_target_partitions(2));
        let reader = Self {
            ctx,
            base,
            rollups,
            registered: RwLock::new(HashSet::new()),
        };
        let raw = reader.base.join(rollups::RAW_DIR);
        if raw.exists() {
            let mut entries = tokio::fs::read_dir(&raw).await?;
            while let Some(entry) = entries.next_entry().await? {
                if entry.file_type().await?.is_dir() {
                    let id = entry.file_name().to_string_lossy().to_string();
                    if let Err(e) = reader.ensure_registered(&id).await {
                        warn!("Could not register metrics for source {id}: {e}");
                    }
                }
            }
        }
        Ok(reader)
    }

    /// Register every table (raw and rollups) the source has files for.
    pub async fn ensure_registered(&self, source_id: &str) -> Result<()> {
        for tier in Tier::ALL {
            if matches!(tier, Tier::Rollup(_)) && !self.rollups {
                continue;
            }
            if self
                .registered
                .read()
                .contains(&(tier, source_id.to_string()))
            {
                continue;
            }
            self.register(tier, source_id).await?;
        }
        Ok(())
    }

    async fn available(&self, tier: Tier, source_id: &str) -> Result<bool, StoreError> {
        self.ensure_registered(source_id)
            .await
            .map_err(StoreError::db)?;
        Ok(self
            .registered
            .read()
            .contains(&(tier, source_id.to_string())))
    }

    async fn has_parquet(dir: &std::path::Path) -> Result<bool> {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(mut entries) = tokio::fs::read_dir(&cur).await else {
                continue;
            };
            while let Some(entry) = entries.next_entry().await? {
                let ft = entry.file_type().await?;
                if ft.is_dir() {
                    stack.push(entry.path());
                } else if entry.path().extension().and_then(|e| e.to_str()) == Some("parquet") {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    async fn register(&self, tier: Tier, source_id: &str) -> Result<()> {
        let dir = self.base.join(tier.dir_name()).join(source_id);
        if !dir.exists() || !Self::has_parquet(&dir).await? {
            return Ok(());
        }
        let dir = dir.canonicalize()?;
        let url = ListingTableUrl::parse(format!("file://{}/", dir.to_string_lossy()))?;
        let format =
            Arc::new(datafusion::datasource::file_format::parquet::ParquetFormat::default());
        let options = ListingOptions::new(format)
            .with_file_extension(".parquet")
            .with_collect_stat(true);
        // Fixed schema (no inference) so every partition reads the same way.
        let config = ListingTableConfig::new(url)
            .with_listing_options(options)
            .with_schema(tier.schema());
        let table = ListingTable::try_new(config)?;
        let name = tier.table(source_id);
        // Two callers can race to register the same table (the writer after a
        // flush and a query); registering over an existing name is an error.
        // Keep the table already there (it reads the same files) instead of
        // swapping it out, which would leave a gap where a concurrent query
        // finds no table at all.
        if let Err(e) = self.ctx.register_table(name.as_str(), Arc::new(table)) {
            if !self.ctx.table_exist(name.as_str()).unwrap_or(false) {
                return Err(e.into());
            }
        }
        self.registered
            .write()
            .insert((tier, source_id.to_string()));
        info!("Registered DataFusion table: {name}");
        Ok(())
    }

    async fn reregister(&self, source_id: &str) -> Result<()> {
        for tier in Tier::ALL {
            let _ = self.ctx.deregister_table(tier.table(source_id));
            self.registered
                .write()
                .remove(&(tier, source_id.to_string()));
        }
        self.ensure_registered(source_id).await
    }

    /// The table to read for a query with this bucket width: the coarsest
    /// rollup that divides it, when that rollup exists for the source.
    async fn tier_for(&self, source_id: &str, bucket_secs: u32) -> Result<Tier, StoreError> {
        if self.rollups {
            if let Some(level) = Level::for_bucket(bucket_secs) {
                if self.available(Tier::Rollup(level), source_id).await? {
                    return Ok(Tier::Rollup(level));
                }
            }
        }
        Ok(Tier::Raw)
    }

    async fn sql(&self, sql: &str) -> Result<Vec<RecordBatch>, StoreError> {
        let df = self.ctx.sql(sql).await.map_err(StoreError::query)?;
        df.collect().await.map_err(StoreError::query)
    }

    pub async fn query_series(
        &self,
        q: &MetricSeriesQuery,
    ) -> Result<MetricSeriesResult, StoreError> {
        validate_metric_name(&q.name).map_err(|e| StoreError::query(e.to_string()))?;
        // 0 means one bucket for the whole range (used by alerts).
        let single = q.bucket_secs == 0;
        let bucket_secs = if single {
            let span = (q.range.end - q.range.start).num_seconds().max(1);
            u32::try_from(span).unwrap_or(u32::MAX)
        } else {
            q.bucket_secs
        };
        let source = q.source_id.to_string();
        let tier = if single {
            Tier::Raw
        } else {
            self.tier_for(&source, bucket_secs).await?
        };
        let mut result = MetricSeriesResult {
            name: q.name.clone(),
            agg: q.agg,
            bucket_secs,
            resolution_secs: match tier {
                Tier::Raw => 0,
                Tier::Rollup(l) => l.secs(),
            },
            series: Vec::new(),
        };
        if !self.available(tier, &source).await? {
            return Ok(result);
        }
        let start = q.range.start.timestamp_micros();
        let bucket = if single {
            format!("to_timestamp_micros({start})")
        } else {
            format!(
                "date_bin(INTERVAL '{bucket_secs} seconds', \"timestamp\", TIMESTAMP '1970-01-01T00:00:00Z')"
            )
        };
        let (aggs, start) = match tier {
            Tier::Raw => (
                "SUM(value) AS s, CAST(COUNT(value) AS BIGINT) AS c, MIN(value) AS mn, MAX(value) AS mx",
                start,
            ),
            // Whole rollup buckets: start from the bucket holding range.start.
            Tier::Rollup(level) => (
                "SUM(value_sum) AS s, CAST(SUM(value_count) AS BIGINT) AS c, MIN(value_min) AS mn, MAX(value_max) AS mx",
                rollups::floor(q.range.start, level).timestamp_micros(),
            ),
        };
        let sql = format!(
            r#"
            SELECT
                {bucket} AS bucket,
                CAST(tags AS VARCHAR) AS tags,
                {aggs}
            FROM {table}
            WHERE CAST(name AS VARCHAR) = {name}
              AND "timestamp" >= to_timestamp_micros({start})
              AND "timestamp" <= to_timestamp_micros({end})
            GROUP BY 1, 2
            "#,
            table = tier.table(&source),
            name = sql_str(&q.name),
            end = q.range.end.timestamp_micros(),
        );
        let batches = self.sql(&sql).await?;

        // group value → bucket → partial
        let mut groups: BTreeMap<Option<String>, BTreeMap<i64, Partial>> = BTreeMap::new();
        let mut tag_cache: HashMap<String, Option<BTreeMap<String, String>>> = HashMap::new();
        for batch in &batches {
            let buckets = ts_micros(batch.column_by_name("bucket").unwrap().as_ref())?;
            let tags = string_col(batch, "tags")?;
            let sums = f64_col(batch, "s")?;
            let counts = i64_col(batch, "c")?;
            let mins = f64_col(batch, "mn")?;
            let maxs = f64_col(batch, "mx")?;
            for i in 0..batch.num_rows() {
                let raw = tags.value(i);
                let parsed = tag_cache
                    .entry(raw.to_string())
                    .or_insert_with(|| serde_json::from_str(raw).ok());
                let Some(tagmap) = parsed else { continue };
                if !q
                    .tag_filters
                    .iter()
                    .all(|f| tagmap.get(&f.key) == Some(&f.value))
                {
                    continue;
                }
                let group = q.group_by.as_ref().and_then(|k| tagmap.get(k).cloned());
                let part = Partial {
                    sum: sums.value(i),
                    count: counts.value(i),
                    min: mins.value(i),
                    max: maxs.value(i),
                };
                groups
                    .entry(group)
                    .or_default()
                    .entry(buckets.value(i))
                    .and_modify(|p| p.merge(&part))
                    .or_insert(part);
            }
        }
        result.series = groups
            .into_iter()
            .map(|(group, buckets)| MetricSeries {
                group,
                points: buckets
                    .into_iter()
                    .map(|(us, p)| MetricPointValue {
                        ts: from_micros(us),
                        value: p.value(q.agg),
                    })
                    .collect(),
            })
            .collect();
        Ok(result)
    }

    pub async fn list(
        &self,
        source_id: Ulid,
        range: &TimeRange,
    ) -> Result<Vec<MetricInfo>, StoreError> {
        let source = source_id.to_string();
        // Ranges over two days read hourly rollups when the source has them.
        let long = range.end - range.start > chrono::Duration::days(2);
        let tier = if long {
            self.tier_for(&source, Level::Hour.secs()).await?
        } else {
            Tier::Raw
        };
        if !self.available(tier, &source).await? {
            return Ok(Vec::new());
        }
        let (count, start) = match tier {
            Tier::Raw => ("COUNT(*)", range.start),
            Tier::Rollup(level) => ("SUM(value_count)", rollups::floor(range.start, level)),
        };
        let sql = format!(
            r#"
            SELECT
                CAST(name AS VARCHAR) AS name,
                CAST(tags AS VARCHAR) AS tags,
                CAST({count} AS BIGINT) AS c,
                MIN("timestamp") AS first_seen,
                MAX("timestamp") AS last_seen
            FROM {table}
            WHERE "timestamp" >= to_timestamp_micros({start})
              AND "timestamp" <= to_timestamp_micros({end})
            GROUP BY 1, 2
            "#,
            table = tier.table(&source),
            start = start.timestamp_micros(),
            end = range.end.timestamp_micros(),
        );
        let batches = self.sql(&sql).await?;
        struct Acc {
            points: u64,
            first: i64,
            last: i64,
            keys: BTreeSet<String>,
        }
        let mut by_name: BTreeMap<String, Acc> = BTreeMap::new();
        for batch in &batches {
            let names = string_col(batch, "name")?;
            let tags = string_col(batch, "tags")?;
            let counts = i64_col(batch, "c")?;
            let firsts = ts_micros(batch.column_by_name("first_seen").unwrap().as_ref())?;
            let lasts = ts_micros(batch.column_by_name("last_seen").unwrap().as_ref())?;
            for i in 0..batch.num_rows() {
                let acc = by_name.entry(names.value(i).to_string()).or_insert(Acc {
                    points: 0,
                    first: i64::MAX,
                    last: i64::MIN,
                    keys: BTreeSet::new(),
                });
                acc.points += counts.value(i) as u64;
                acc.first = acc.first.min(firsts.value(i));
                acc.last = acc.last.max(lasts.value(i));
                if let Ok(map) = serde_json::from_str::<BTreeMap<String, String>>(tags.value(i)) {
                    acc.keys.extend(map.into_keys());
                }
            }
        }
        Ok(by_name
            .into_iter()
            .map(|(name, a)| MetricInfo {
                name,
                points: a.points,
                first_seen: from_micros(a.first),
                last_seen: from_micros(a.last),
                tag_keys: a.keys.into_iter().collect(),
            })
            .collect())
    }

    /// Drop raw and rollup `date=` partitions strictly older than `cutoff`.
    pub async fn prune_before(&self, cutoff: DateTime<Utc>) -> Result<u64, StoreError> {
        self.prune_tiers(cutoff, &Tier::ALL).await
    }

    /// Drop only raw-point partitions older than `cutoff`; rollups stay.
    pub async fn prune_raw_before(&self, cutoff: DateTime<Utc>) -> Result<u64, StoreError> {
        self.prune_tiers(cutoff, &[Tier::Raw]).await
    }

    async fn prune_tiers(&self, cutoff: DateTime<Utc>, tiers: &[Tier]) -> Result<u64, StoreError> {
        let cutoff_day = cutoff.date_naive();
        let mut removed = 0u64;
        let mut touched = BTreeSet::new();
        for tier in tiers {
            let root = self.base.join(tier.dir_name());
            if !root.exists() {
                continue;
            }
            let mut sources = tokio::fs::read_dir(&root).await.map_err(StoreError::db)?;
            while let Some(src) = sources.next_entry().await.map_err(StoreError::db)? {
                if !src.file_type().await.map_err(StoreError::db)?.is_dir() {
                    continue;
                }
                let mut parts = tokio::fs::read_dir(src.path())
                    .await
                    .map_err(StoreError::db)?;
                while let Some(part) = parts.next_entry().await.map_err(StoreError::db)? {
                    let name = part.file_name().to_string_lossy().to_string();
                    let Some(day) = name
                        .strip_prefix("date=")
                        .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    else {
                        continue;
                    };
                    if day < cutoff_day {
                        tokio::fs::remove_dir_all(part.path())
                            .await
                            .map_err(StoreError::db)?;
                        removed += 1;
                        touched.insert(src.file_name().to_string_lossy().to_string());
                    }
                }
            }
        }
        for id in touched {
            if let Err(e) = self.reregister(&id).await {
                warn!(source_id = %id, error = %e, "metrics re-register after prune failed");
            }
        }
        Ok(removed)
    }
}
