//! Read-only SQL over a single source.
//!
//! Each request gets a fresh DataFusion `SessionContext` that can see only
//! the caller's source: `events`, `metrics`, and the rollup tables
//! `metrics_1m` and `metrics_1h` (bucket start in `timestamp`, plus
//! `value_sum`, `value_count`, `value_min`, `value_max`). Nothing else is registered, so a query cannot reach another
//! source's files. DDL, DML and other statements are refused, memory is
//! capped, rows are capped, and the whole request has a time limit.

use std::{path::PathBuf, sync::Arc, time::Duration};

use arrow::{datatypes::SchemaRef, json::ArrayWriter, record_batch::RecordBatch};
use datafusion::{
    datasource::{
        listing::{ListingOptions, ListingTable, ListingTableConfig, ListingTableUrl},
        MemTable,
    },
    execution::{
        context::{SQLOptions, SessionConfig, SessionContext},
        runtime_env::RuntimeEnvBuilder,
    },
    prelude::DataFrame,
};
use futures::StreamExt;
use ulid::Ulid;

use stomatopod_core::{
    error::StoreError,
    query::sql::{SqlColumn, SqlQueryResult, MAX_SQL_ROWS},
};

use super::{arrow_schema::event_schema, metrics::metric_schema, rollups};

/// Memory a single SQL request may use before DataFusion errors out.
const SQL_MEMORY_LIMIT: usize = 512 * 1024 * 1024;
/// Wall-clock limit for one SQL request.
const SQL_TIMEOUT: Duration = Duration::from_secs(30);

pub struct SqlEngine {
    /// The storage data dir.
    base: PathBuf,
    /// Expose `metrics_1m` and `metrics_1h`.
    rollups: bool,
}

impl SqlEngine {
    pub fn new(base: PathBuf, rollups: bool) -> Self {
        Self { base, rollups }
    }

    async fn has_parquet(dir: &std::path::Path) -> bool {
        let mut stack = vec![dir.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(mut entries) = tokio::fs::read_dir(&cur).await else {
                continue;
            };
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().and_then(|e| e.to_str()) == Some("parquet") {
                    return true;
                }
            }
        }
        false
    }

    /// Register `name` as the Parquet tree at `dir`, or as an empty table with
    /// the same schema when the source has no files yet.
    async fn register(
        ctx: &SessionContext,
        name: &str,
        dir: PathBuf,
        schema: SchemaRef,
    ) -> Result<(), StoreError> {
        if Self::has_parquet(&dir).await {
            let dir = dir.canonicalize().map_err(StoreError::db)?;
            let url = ListingTableUrl::parse(format!("file://{}/", dir.to_string_lossy()))
                .map_err(StoreError::db)?;
            let options = ListingOptions::new(Arc::new(
                datafusion::datasource::file_format::parquet::ParquetFormat::default(),
            ))
            .with_file_extension(".parquet");
            let config = ListingTableConfig::new(url)
                .with_listing_options(options)
                .with_schema(schema);
            let table = ListingTable::try_new(config).map_err(StoreError::db)?;
            ctx.register_table(name, Arc::new(table))
                .map_err(StoreError::db)?;
        } else {
            let table = MemTable::try_new(schema, vec![vec![]]).map_err(StoreError::db)?;
            ctx.register_table(name, Arc::new(table))
                .map_err(StoreError::db)?;
        }
        Ok(())
    }

    async fn context(&self, source_id: Ulid) -> Result<SessionContext, StoreError> {
        let runtime = RuntimeEnvBuilder::new()
            .with_memory_limit(SQL_MEMORY_LIMIT, 1.0)
            .build_arc()
            .map_err(StoreError::db)?;
        let config = SessionConfig::new()
            .with_target_partitions(2)
            .with_information_schema(true);
        let mut ctx = SessionContext::new_with_config_rt(config, runtime);
        // json_get(properties, 'plan'), json_get_str, ... and the -> operators.
        datafusion_functions_json::register_all(&mut ctx).map_err(StoreError::db)?;
        let id = source_id.to_string();
        Self::register(
            &ctx,
            "events",
            self.base.join("parquet").join(&id),
            event_schema(),
        )
        .await?;
        Self::register(
            &ctx,
            "metrics",
            self.base.join(rollups::RAW_DIR).join(&id),
            metric_schema(),
        )
        .await?;
        if self.rollups {
            for level in rollups::Level::ALL {
                Self::register(
                    &ctx,
                    level.sql_table(),
                    self.base.join(level.dir_name()).join(&id),
                    rollups::rollup_schema(),
                )
                .await?;
            }
        }
        Ok(ctx)
    }

    pub async fn run(
        &self,
        source_id: Ulid,
        sql: &str,
        max_rows: usize,
    ) -> Result<SqlQueryResult, StoreError> {
        let started = std::time::Instant::now();
        let max_rows = max_rows.clamp(1, MAX_SQL_ROWS);
        let ctx = self.context(source_id).await?;
        let options = SQLOptions::new()
            .with_allow_ddl(false)
            .with_allow_dml(false)
            .with_allow_statements(false);
        let work = async {
            let df: DataFrame = ctx
                .sql_with_options(sql, options)
                .await
                .map_err(StoreError::query)?;
            let schema = df.schema().inner().clone();
            let mut stream = df.execute_stream().await.map_err(StoreError::query)?;
            let mut batches: Vec<RecordBatch> = Vec::new();
            let mut rows = 0usize;
            let mut truncated = false;
            while let Some(batch) = stream.next().await {
                let batch = batch.map_err(StoreError::query)?;
                let room = max_rows - rows;
                if batch.num_rows() > room {
                    batches.push(batch.slice(0, room));
                    truncated = true;
                    break;
                }
                rows += batch.num_rows();
                batches.push(batch);
                if rows == max_rows {
                    // Peek once more to report truncation honestly.
                    truncated = matches!(stream.next().await, Some(Ok(b)) if b.num_rows() > 0);
                    break;
                }
            }
            Ok::<_, StoreError>((schema, batches, truncated))
        };
        let (schema, batches, truncated) =
            tokio::time::timeout(SQL_TIMEOUT, work)
                .await
                .map_err(|_| {
                    StoreError::query(format!("query took longer than {}s", SQL_TIMEOUT.as_secs()))
                })??;

        let columns = schema
            .fields()
            .iter()
            .map(|f| SqlColumn {
                name: f.name().clone(),
                data_type: f.data_type().to_string(),
            })
            .collect();
        let rows = batches_to_rows(&batches)?;
        Ok(SqlQueryResult {
            columns,
            rows,
            truncated,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }
}

fn batches_to_rows(
    batches: &[RecordBatch],
) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, StoreError> {
    if batches.iter().all(|b| b.num_rows() == 0) {
        return Ok(Vec::new());
    }
    let mut writer = ArrayWriter::new(Vec::new());
    for batch in batches {
        writer.write(batch).map_err(StoreError::query)?;
    }
    writer.finish().map_err(StoreError::query)?;
    let bytes = writer.into_inner();
    serde_json::from_slice(&bytes).map_err(|e| StoreError::Serialization(e.to_string()))
}
