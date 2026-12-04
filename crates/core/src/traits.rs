use async_trait::async_trait;
use ulid::Ulid;

use crate::{
    domain::{
        alert_channel::AlertChannel,
        analytics_alert::{AnalyticsAlert, AnalyticsAlertFire},
        api_key::ApiKey,
        digest::DigestSubscription,
        org::{Funnel, Organization, User},
        saved_query::SavedQuery,
        site::Site,
    },
    error::StoreError,
    query::{
        analytics::{EntryPages, ExitPages, RawEventRow, SessionRow, TopSparklines},
        events::EventQuery,
        funnel::{FunnelQuery, FunnelResult},
        metrics::{MetricInfo, MetricSeriesQuery, MetricSeriesResult},
        pageviews::{Filter, PageviewsQuery, PageviewsResult, TimeRange, TopList, TopListField},
        sql::SqlQueryResult,
    },
};

use crate::domain::{event::Event, metric::MetricPoint};

/// Primary analytics write + query interface.
///
/// All web/ingest code holds `Arc<dyn StorageBackend>` — concrete backend
/// types are never imported outside `crates/store` and the server binary.
#[async_trait]
pub trait StorageBackend: Send + Sync + 'static {
    // ---- Write path ----

    /// Enqueue a batch of events. Returns only after durability is guaranteed
    /// (WAL flush for the embedded backend; ack for remote backends).
    async fn ingest_events(&self, events: Vec<Event>) -> Result<(), StoreError>;

    /// Enqueue a batch of metric points. Callers validate points first
    /// (`MetricPoint::validate`); same durability contract as events.
    async fn ingest_metrics(&self, points: Vec<MetricPoint>) -> Result<(), StoreError>;

    // ---- Metric queries ----

    /// Bucketed time series for one metric, optionally split by a tag.
    async fn query_metric_series(
        &self,
        q: &MetricSeriesQuery,
    ) -> Result<MetricSeriesResult, StoreError>;

    /// Catalog of metric names seen for a source within `range`.
    async fn list_metrics(
        &self,
        source_id: Ulid,
        range: &TimeRange,
    ) -> Result<Vec<MetricInfo>, StoreError>;

    // ---- SQL ----

    /// Run a read-only SQL statement against one source's data, exposed as
    /// the tables `events` and `metrics`. Returns at most `max_rows` rows.
    /// Invalid or disallowed SQL is reported as `StoreError::Query`.
    async fn run_sql(
        &self,
        source_id: Ulid,
        sql: &str,
        max_rows: usize,
    ) -> Result<SqlQueryResult, StoreError>;

    // ---- Analytics queries ----

    async fn query_pageviews(&self, q: &PageviewsQuery) -> Result<PageviewsResult, StoreError>;

    /// Group pageviews by a single dimension (URL, referrer, country, browser,
    /// device type, OS, or region) and return the top `limit` values ordered
    /// by traffic. `filters` further narrows the rows (ANDed together).
    async fn query_top_list(
        &self,
        site_id: Ulid,
        field: TopListField,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<TopList, StoreError>;

    async fn query_custom_events(&self, q: &EventQuery) -> Result<TopList, StoreError>;

    async fn query_funnel(&self, q: &FunnelQuery) -> Result<FunnelResult, StoreError>;

    // ---- Tier-2 analytics queries ----

    /// Top entry pages (where sessions begin) over `range`, with bounce rate.
    async fn query_entry_pages(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<EntryPages, StoreError>;

    /// Top exit pages (where sessions end) over `range`, with exit rate.
    async fn query_exit_pages(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<ExitPages, StoreError>;

    /// Derived session rows for export (newest first).
    async fn query_sessions(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
    ) -> Result<Vec<SessionRow>, StoreError>;

    /// Raw event rows for export (newest first).
    async fn query_events_list(
        &self,
        site_id: Ulid,
        range: &TimeRange,
        limit: u32,
    ) -> Result<Vec<RawEventRow>, StoreError>;

    // ---- Tier-3 analytics queries ----

    /// Per-value daily mini timeseries for the top `limit` values of a
    /// dimension over `range`. Powers the sparklines next to top-N rows.
    async fn query_top_sparklines(
        &self,
        site_id: Ulid,
        field: TopListField,
        range: &TimeRange,
        limit: u32,
        filters: &[Filter],
    ) -> Result<TopSparklines, StoreError>;

    /// Delete analytics events strictly older than `cutoff`. Used by the
    /// retention loop. Returns the number of logical partitions/rows removed
    /// (best-effort for logging; may be zero when nothing matched).
    async fn prune_events_before(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, StoreError>;

    /// Delete raw metric points strictly older than `cutoff`, keeping any
    /// rollups. Backends without rollups can keep the default no-op.
    async fn prune_raw_metrics_before(
        &self,
        _cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, StoreError> {
        Ok(0)
    }
}

/// Metadata CRUD: sites, orgs, users, funnels.
///
/// The self-hosted appliance backs this with SQLite. Other products may
/// implement the trait against a remote store.
#[async_trait]
pub trait MetaStore: Send + Sync + 'static {
    // ---- Sites ----
    async fn create_site(&self, site: &Site) -> Result<(), StoreError>;
    async fn update_site(&self, site: &Site) -> Result<(), StoreError>;
    async fn get_site(&self, id: Ulid) -> Result<Option<Site>, StoreError>;
    async fn get_site_by_key(&self, public_key: &str) -> Result<Option<Site>, StoreError>;
    async fn get_site_by_domain(&self, domain: &str) -> Result<Option<Site>, StoreError>;
    async fn list_sites(&self, org_id: Ulid) -> Result<Vec<Site>, StoreError>;
    async fn delete_site(&self, id: Ulid) -> Result<(), StoreError>;

    // ---- Organizations ----
    async fn create_org(&self, org: &Organization) -> Result<(), StoreError>;
    async fn get_org(&self, id: Ulid) -> Result<Option<Organization>, StoreError>;
    async fn list_orgs(&self) -> Result<Vec<Organization>, StoreError>;

    // ---- Users ----
    async fn create_user(&self, user: &User) -> Result<(), StoreError>;
    async fn get_user_by_email(&self, email: &str) -> Result<Option<User>, StoreError>;
    async fn get_user(&self, id: Ulid) -> Result<Option<User>, StoreError>;
    /// Replace the password hash for an existing user (owner password rotation).
    async fn update_user_password(&self, id: Ulid, password_hash: &str) -> Result<(), StoreError>;

    // ---- Funnels ----
    async fn create_funnel(&self, funnel: &Funnel) -> Result<(), StoreError>;
    async fn get_funnel(&self, id: Ulid) -> Result<Option<Funnel>, StoreError>;
    async fn list_funnels(&self, site_id: Ulid) -> Result<Vec<Funnel>, StoreError>;
    async fn delete_funnel(&self, id: Ulid) -> Result<(), StoreError>;

    // ---- Saved SQL queries ----
    /// Insert or replace (by source and name) a saved query.
    async fn upsert_saved_query(&self, q: &SavedQuery) -> Result<SavedQuery, StoreError>;
    async fn get_saved_query(
        &self,
        site_id: Ulid,
        name: &str,
    ) -> Result<Option<SavedQuery>, StoreError>;
    async fn list_saved_queries(&self, site_id: Ulid) -> Result<Vec<SavedQuery>, StoreError>;
    /// Returns whether a query was removed.
    async fn delete_saved_query(&self, site_id: Ulid, name: &str) -> Result<bool, StoreError>;

    // ---- Analytics alerts ----
    async fn create_analytics_alert(&self, alert: &AnalyticsAlert) -> Result<(), StoreError>;
    async fn get_analytics_alert(&self, id: Ulid) -> Result<Option<AnalyticsAlert>, StoreError>;
    async fn list_analytics_alerts(&self, site_id: Ulid)
        -> Result<Vec<AnalyticsAlert>, StoreError>;
    /// All enabled alerts across every site — used by the evaluator loop.
    async fn list_enabled_analytics_alerts(&self) -> Result<Vec<AnalyticsAlert>, StoreError>;
    async fn set_analytics_alert_enabled(&self, id: Ulid, enabled: bool) -> Result<(), StoreError>;
    async fn delete_analytics_alert(&self, id: Ulid) -> Result<(), StoreError>;
    async fn record_analytics_alert_fire(
        &self,
        fire: &AnalyticsAlertFire,
    ) -> Result<(), StoreError>;
    /// Most recent fire time for an alert, for cooldown enforcement.
    async fn last_analytics_alert_fire(
        &self,
        alert_id: Ulid,
    ) -> Result<Option<AnalyticsAlertFire>, StoreError>;

    // ---- Analytics digest subscriptions ----
    async fn upsert_digest_subscription(&self, sub: &DigestSubscription) -> Result<(), StoreError>;
    async fn get_digest_subscription(
        &self,
        user_id: Ulid,
        site_id: Ulid,
    ) -> Result<Option<DigestSubscription>, StoreError>;
    async fn delete_digest_subscription(
        &self,
        user_id: Ulid,
        site_id: Ulid,
    ) -> Result<(), StoreError>;
    /// All enabled subscriptions across every site — used by the digest
    /// scheduler loop.
    async fn list_enabled_digest_subscriptions(
        &self,
    ) -> Result<Vec<DigestSubscription>, StoreError>;
    /// Increment the consecutive-bounce counter, disabling the subscription
    /// once it reaches `disable_at`.
    async fn record_digest_bounce(&self, id: Ulid, disable_at: u32) -> Result<(), StoreError>;

    // ---- API keys ----
    async fn create_api_key(&self, key: &ApiKey) -> Result<(), StoreError>;
    async fn list_api_keys(&self, org_id: Ulid) -> Result<Vec<ApiKey>, StoreError>;
    async fn get_api_key_by_hash(&self, key_hash: &str) -> Result<Option<ApiKey>, StoreError>;
    async fn touch_api_key(&self, id: Ulid) -> Result<(), StoreError>;
    async fn delete_api_key(&self, id: Ulid) -> Result<(), StoreError>;

    // ---- Alert channels ----
    async fn create_alert_channel(&self, channel: &AlertChannel) -> Result<(), StoreError>;
    async fn list_alert_channels(&self, site_id: Ulid) -> Result<Vec<AlertChannel>, StoreError>;
    async fn delete_alert_channel(&self, id: Ulid) -> Result<(), StoreError>;
}
