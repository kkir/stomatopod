pub mod arrow_schema;
pub mod buffer;
pub mod meta;
pub mod metrics;
pub mod persistence;
pub mod reader;
pub mod rollups;
pub mod sql;
pub mod util;
pub mod wal;
pub mod wal_common;
pub mod writer;

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tracing::info;
use ulid::Ulid;

use stomatopod_core::{
    config::EmbeddedConfig,
    domain::{event::Event, metric::MetricPoint},
    error::StoreError,
    query::{
        analytics::{EntryPages, ExitPages, RawEventRow, SessionRow, TopSparklines},
        events::EventQuery,
        funnel::{FunnelQuery, FunnelResult},
        metrics::{MetricInfo, MetricSeriesQuery, MetricSeriesResult},
        pageviews::{Filter, PageviewsQuery, PageviewsResult, TimeRange, TopList, TopListField},
        sql::SqlQueryResult,
    },
    traits::{MetaStore, StorageBackend},
};

use self::{
    buffer::EventBuffer,
    meta::SqliteMeta,
    metrics::{MetricBuffer, MetricsReader, MetricsWriter},
    reader::EmbeddedReader,
    sql::SqlEngine,
    wal::{MetricsWal, Wal},
    writer::ParquetWriter,
};

pub struct EmbeddedBackend {
    /// Shared with the metrics writer; pass to [`rollups::compact`] when
    /// compacting by hand.
    pub flush_lock: rollups::FlushLock,
    pub meta: Arc<SqliteMeta>,
    pub reader: Arc<EmbeddedReader>,
    pub metrics: Arc<MetricsReader>,
    sql: SqlEngine,
    tx: mpsc::Sender<Vec<Event>>,
    metrics_tx: mpsc::Sender<Vec<MetricPoint>>,
}

impl EmbeddedBackend {
    pub async fn open(cfg: &EmbeddedConfig) -> anyhow::Result<Self> {
        let data_dir = cfg.data_dir.clone();
        tokio::fs::create_dir_all(&data_dir).await?;
        // Refuse to run on ephemeral container storage that would be wiped on
        // the next redeploy (no-op outside containers / when opted out).
        persistence::ensure_persistent(cfg, &data_dir)?;
        tokio::fs::create_dir_all(data_dir.join("parquet")).await?;
        tokio::fs::create_dir_all(data_dir.join("wal")).await?;

        let meta = Arc::new(SqliteMeta::open(&data_dir.join("meta.db")).await?);
        let wal = Wal::open(&data_dir.join("wal"), cfg.wal_fsync_interval_ms)?;
        let buffer = Arc::new(EventBuffer::new(cfg.parquet_flush_rows * 4));
        let reader = Arc::new(EmbeddedReader::new(data_dir.join("parquet")).await?);

        // Channel for batched writes from the ingest handler
        let (tx, rx) = mpsc::channel::<Vec<Event>>(256);

        // Replay WAL into buffer on startup
        wal.replay(&buffer)?;
        info!("WAL replay complete, starting Parquet flush workers");

        // Start background Parquet flush task
        let flush_writer = ParquetWriter::new(
            data_dir.join("parquet"),
            cfg.parquet_flush_rows,
            cfg.parquet_flush_interval_s,
        );
        tokio::spawn(flush_writer.run(rx, buffer.clone(), wal.clone(), reader.clone()));

        // Metric points: separate WAL, buffer and Parquet tree.
        let metrics_dir = data_dir.join("metrics");
        tokio::fs::create_dir_all(&metrics_dir).await?;
        let metrics_wal =
            MetricsWal::open_metrics(&data_dir.join("wal-metrics"), cfg.wal_fsync_interval_ms)?;
        let metrics_buffer = Arc::new(MetricBuffer::new(cfg.parquet_flush_rows.max(1_000) * 4));
        metrics_wal.replay(&metrics_buffer)?;
        let metrics = Arc::new(MetricsReader::new(data_dir.clone(), cfg.metric_rollups).await?);
        let (metrics_tx, metrics_rx) = mpsc::channel::<Vec<MetricPoint>>(256);
        let sql = SqlEngine::new(data_dir.clone(), cfg.metric_rollups);
        let flush_lock = rollups::FlushLock::default();
        let metrics_writer = MetricsWriter::new(
            data_dir.clone(),
            cfg.parquet_flush_rows.max(1_000),
            cfg.parquet_flush_interval_s,
            cfg.metric_rollups,
            flush_lock.clone(),
        );
        tokio::spawn(metrics_writer.run(metrics_rx, metrics_buffer, metrics_wal, metrics.clone()));
        if cfg.metric_rollups {
            // Compacts flush files and backfills days written before rollups.
            tokio::spawn(rollups::run_compactor(data_dir.clone(), flush_lock.clone()));
        }

        Ok(Self {
            flush_lock,
            meta,
            reader,
            metrics,
            sql,
            tx,
            metrics_tx,
        })
    }
}

#[async_trait]
impl StorageBackend for EmbeddedBackend {
    async fn ingest_events(&self, events: Vec<Event>) -> Result<(), StoreError> {
        self.tx
            .send(events)
            .await
            .map_err(|_| StoreError::Unavailable("ingest channel closed".into()))
    }

    async fn ingest_metrics(&self, points: Vec<MetricPoint>) -> Result<(), StoreError> {
        if points.is_empty() {
            return Ok(());
        }
        self.metrics_tx
            .send(points)
            .await
            .map_err(|_| StoreError::Unavailable("metrics ingest channel closed".into()))
    }

    async fn run_sql(
        &self,
        source_id: Ulid,
        sql: &str,
        max_rows: usize,
    ) -> Result<SqlQueryResult, StoreError> {
        self.sql.run(source_id, sql, max_rows).await
    }

    async fn query_metric_series(
        &self,
        q: &MetricSeriesQuery,
    ) -> Result<MetricSeriesResult, StoreError> {
        self.metrics.query_series(q).await
    }

    async fn list_metrics(
        &self,
        source_id: Ulid,
        range: &TimeRange,
    ) -> Result<Vec<MetricInfo>, StoreError> {
        self.metrics.list(source_id, range).await
    }

    async fn query_pageviews(&self, q: &PageviewsQuery) -> Result<PageviewsResult, StoreError> {
        self.reader.query_pageviews(q).await
    }

    async fn query_top_list(
        &self,
        site_id: Ulid,
        field: TopListField,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<TopList, StoreError> {
        self.reader
            .query_top_list(site_id, field, range, limit, filters)
            .await
    }

    async fn query_custom_events(&self, q: &EventQuery) -> Result<TopList, StoreError> {
        self.reader.query_custom_events(q).await
    }

    async fn query_funnel(&self, q: &FunnelQuery) -> Result<FunnelResult, StoreError> {
        self.reader.query_funnel(q).await
    }

    async fn query_entry_pages(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<EntryPages, StoreError> {
        self.reader
            .query_entry_pages(site_id, range, limit, filters)
            .await
    }

    async fn query_exit_pages(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<ExitPages, StoreError> {
        self.reader
            .query_exit_pages(site_id, range, limit, filters)
            .await
    }

    async fn query_sessions(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
    ) -> Result<Vec<SessionRow>, StoreError> {
        self.reader.query_sessions(site_id, range, limit).await
    }

    async fn query_events_list(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
    ) -> Result<Vec<RawEventRow>, StoreError> {
        self.reader.query_events_list(site_id, range, limit).await
    }

    async fn query_top_sparklines(
        &self,
        site_id: Ulid,
        field: TopListField,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<TopSparklines, StoreError> {
        self.reader
            .query_top_sparklines(site_id, field, range, limit, filters)
            .await
    }

    async fn prune_events_before(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, StoreError> {
        let events = self.reader.prune_before(cutoff).await?;
        let metrics = self.metrics.prune_before(cutoff).await?;
        Ok(events + metrics)
    }

    async fn prune_raw_metrics_before(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, StoreError> {
        self.metrics.prune_raw_before(cutoff).await
    }
}

// Forward MetaStore calls to the SQLite meta store
#[async_trait]
impl MetaStore for EmbeddedBackend {
    async fn create_site(
        &self,
        site: &stomatopod_core::domain::site::Site,
    ) -> Result<(), StoreError> {
        self.meta.create_site(site).await
    }

    async fn update_site(
        &self,
        site: &stomatopod_core::domain::site::Site,
    ) -> Result<(), StoreError> {
        self.meta.update_site(site).await
    }

    async fn get_site(
        &self,
        id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::site::Site>, StoreError> {
        self.meta.get_site(id).await
    }

    async fn get_site_by_key(
        &self,
        public_key: &str,
    ) -> Result<Option<stomatopod_core::domain::site::Site>, StoreError> {
        self.meta.get_site_by_key(public_key).await
    }

    async fn get_site_by_domain(
        &self,
        domain: &str,
    ) -> Result<Option<stomatopod_core::domain::site::Site>, StoreError> {
        self.meta.get_site_by_domain(domain).await
    }

    async fn list_sites(
        &self,
        org_id: Ulid,
    ) -> Result<Vec<stomatopod_core::domain::site::Site>, StoreError> {
        self.meta.list_sites(org_id).await
    }

    async fn delete_site(&self, id: Ulid) -> Result<(), StoreError> {
        self.meta.delete_site(id).await
    }

    async fn create_org(
        &self,
        org: &stomatopod_core::domain::org::Organization,
    ) -> Result<(), StoreError> {
        self.meta.create_org(org).await
    }

    async fn get_org(
        &self,
        id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::org::Organization>, StoreError> {
        self.meta.get_org(id).await
    }

    async fn list_orgs(
        &self,
    ) -> Result<Vec<stomatopod_core::domain::org::Organization>, StoreError> {
        self.meta.list_orgs().await
    }

    async fn create_user(
        &self,
        user: &stomatopod_core::domain::org::User,
    ) -> Result<(), StoreError> {
        self.meta.create_user(user).await
    }

    async fn get_user_by_email(
        &self,
        email: &str,
    ) -> Result<Option<stomatopod_core::domain::org::User>, StoreError> {
        self.meta.get_user_by_email(email).await
    }

    async fn get_user(
        &self,
        id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::org::User>, StoreError> {
        self.meta.get_user(id).await
    }

    async fn update_user_password(&self, id: Ulid, password_hash: &str) -> Result<(), StoreError> {
        self.meta.update_user_password(id, password_hash).await
    }

    async fn upsert_saved_query(
        &self,
        q: &stomatopod_core::domain::saved_query::SavedQuery,
    ) -> Result<stomatopod_core::domain::saved_query::SavedQuery, StoreError> {
        self.meta.upsert_saved_query(q).await
    }

    async fn get_saved_query(
        &self,
        site_id: Ulid,
        name: &str,
    ) -> Result<Option<stomatopod_core::domain::saved_query::SavedQuery>, StoreError> {
        self.meta.get_saved_query(site_id, name).await
    }

    async fn list_saved_queries(
        &self,
        site_id: Ulid,
    ) -> Result<Vec<stomatopod_core::domain::saved_query::SavedQuery>, StoreError> {
        self.meta.list_saved_queries(site_id).await
    }

    async fn delete_saved_query(&self, site_id: Ulid, name: &str) -> Result<bool, StoreError> {
        self.meta.delete_saved_query(site_id, name).await
    }

    async fn create_funnel(
        &self,
        funnel: &stomatopod_core::domain::org::Funnel,
    ) -> Result<(), StoreError> {
        self.meta.create_funnel(funnel).await
    }

    async fn get_funnel(
        &self,
        id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::org::Funnel>, StoreError> {
        self.meta.get_funnel(id).await
    }

    async fn list_funnels(
        &self,
        site_id: Ulid,
    ) -> Result<Vec<stomatopod_core::domain::org::Funnel>, StoreError> {
        self.meta.list_funnels(site_id).await
    }

    async fn delete_funnel(&self, id: Ulid) -> Result<(), StoreError> {
        self.meta.delete_funnel(id).await
    }

    async fn create_analytics_alert(
        &self,
        alert: &stomatopod_core::domain::analytics_alert::AnalyticsAlert,
    ) -> Result<(), StoreError> {
        self.meta.create_analytics_alert(alert).await
    }

    async fn get_analytics_alert(
        &self,
        id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::analytics_alert::AnalyticsAlert>, StoreError> {
        self.meta.get_analytics_alert(id).await
    }

    async fn list_analytics_alerts(
        &self,
        site_id: Ulid,
    ) -> Result<Vec<stomatopod_core::domain::analytics_alert::AnalyticsAlert>, StoreError> {
        self.meta.list_analytics_alerts(site_id).await
    }

    async fn list_enabled_analytics_alerts(
        &self,
    ) -> Result<Vec<stomatopod_core::domain::analytics_alert::AnalyticsAlert>, StoreError> {
        self.meta.list_enabled_analytics_alerts().await
    }

    async fn set_analytics_alert_enabled(&self, id: Ulid, enabled: bool) -> Result<(), StoreError> {
        self.meta.set_analytics_alert_enabled(id, enabled).await
    }

    async fn delete_analytics_alert(&self, id: Ulid) -> Result<(), StoreError> {
        self.meta.delete_analytics_alert(id).await
    }

    async fn record_analytics_alert_fire(
        &self,
        fire: &stomatopod_core::domain::analytics_alert::AnalyticsAlertFire,
    ) -> Result<(), StoreError> {
        self.meta.record_analytics_alert_fire(fire).await
    }

    async fn last_analytics_alert_fire(
        &self,
        alert_id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::analytics_alert::AnalyticsAlertFire>, StoreError>
    {
        self.meta.last_analytics_alert_fire(alert_id).await
    }

    async fn upsert_digest_subscription(
        &self,
        sub: &stomatopod_core::domain::digest::DigestSubscription,
    ) -> Result<(), StoreError> {
        self.meta.upsert_digest_subscription(sub).await
    }

    async fn get_digest_subscription(
        &self,
        user_id: Ulid,
        site_id: Ulid,
    ) -> Result<Option<stomatopod_core::domain::digest::DigestSubscription>, StoreError> {
        self.meta.get_digest_subscription(user_id, site_id).await
    }

    async fn delete_digest_subscription(
        &self,
        user_id: Ulid,
        site_id: Ulid,
    ) -> Result<(), StoreError> {
        self.meta.delete_digest_subscription(user_id, site_id).await
    }

    async fn list_enabled_digest_subscriptions(
        &self,
    ) -> Result<Vec<stomatopod_core::domain::digest::DigestSubscription>, StoreError> {
        self.meta.list_enabled_digest_subscriptions().await
    }

    async fn record_digest_bounce(&self, id: Ulid, disable_at: u32) -> Result<(), StoreError> {
        self.meta.record_digest_bounce(id, disable_at).await
    }

    async fn create_api_key(
        &self,
        key: &stomatopod_core::domain::api_key::ApiKey,
    ) -> Result<(), StoreError> {
        self.meta.create_api_key(key).await
    }

    async fn list_api_keys(
        &self,
        org_id: Ulid,
    ) -> Result<Vec<stomatopod_core::domain::api_key::ApiKey>, StoreError> {
        self.meta.list_api_keys(org_id).await
    }

    async fn get_api_key_by_hash(
        &self,
        key_hash: &str,
    ) -> Result<Option<stomatopod_core::domain::api_key::ApiKey>, StoreError> {
        self.meta.get_api_key_by_hash(key_hash).await
    }

    async fn touch_api_key(&self, id: Ulid) -> Result<(), StoreError> {
        self.meta.touch_api_key(id).await
    }

    async fn delete_api_key(&self, id: Ulid) -> Result<(), StoreError> {
        self.meta.delete_api_key(id).await
    }

    async fn create_alert_channel(
        &self,
        channel: &stomatopod_core::domain::alert_channel::AlertChannel,
    ) -> Result<(), StoreError> {
        self.meta.create_alert_channel(channel).await
    }

    async fn list_alert_channels(
        &self,
        site_id: Ulid,
    ) -> Result<Vec<stomatopod_core::domain::alert_channel::AlertChannel>, StoreError> {
        self.meta.list_alert_channels(site_id).await
    }

    async fn delete_alert_channel(&self, id: Ulid) -> Result<(), StoreError> {
        self.meta.delete_alert_channel(id).await
    }
}
