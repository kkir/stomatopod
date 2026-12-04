//! The `stomatopod serve` command: load config, open storage, spawn the
//! background workers, and serve the console merged onto the REST/ingest
//! router.

use std::{net::SocketAddr, sync::Arc};

use anyhow::Result;
use axum::middleware::{from_fn, from_fn_with_state};
use clap::Parser;
use config::{Config as ConfigBuilder, Environment, File};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use dashmap::DashMap;
use stomatopod_api::{
    digest::{self, DigestNotifier},
    middleware::{auth::require_auth, security_headers::security_headers},
    router::build_router,
    state::AppState,
};
use stomatopod_core::config::{Config, StorageConfig};
use stomatopod_ingest::{batch::run_batcher, geo::GeoLookup};
use stomatopod_store::EmbeddedBackend;

use crate::alerts;

/// The Stomatopod server binary. Analytics querying lives in the separate
/// `stoma` CLI; this binary only runs the server.
#[derive(Parser)]
#[command(name = "stomatopod", about = "Stomatopod analytics server")]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Config file path.
    #[arg(long, default_value = "stomatopod.toml")]
    config: String,
}

#[derive(clap::Subcommand)]
enum Commands {
    /// Start the analytics server.
    Serve {
        #[arg(long)]
        port: Option<u16>,
    },
    /// Copy the console's static files (stylesheet, scripts) out of this
    /// binary's build into a directory served at runtime. Run it where the
    /// build ran, e.g. in the Docker build stage.
    BundleAssets {
        #[arg(long, default_value = "assets")]
        out: std::path::PathBuf,
    },
}

/// Synchronous entry point called from `main` on the native (server) build.
/// Builds a Tokio runtime and drives the async server to completion.
pub fn run() -> Result<()> {
    // Initialize tracing.
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async_main())
}

async fn async_main() -> Result<()> {
    let cli = Cli::parse();

    match &cli.command {
        Commands::Serve { port } => {
            let cfg = load_config(&cli.config)?;
            let cfg = if let Some(p) = port {
                Config {
                    listen: stomatopod_core::config::ListenConfig {
                        port: *p,
                        ..cfg.listen
                    },
                    ..cfg
                }
            } else {
                cfg
            };
            serve(cfg).await
        }
        Commands::BundleAssets { out } => {
            let exe = std::fs::read(std::env::current_exe()?)?;
            stomatopod_app::bundle_assets(&exe, out)?;
            info!("Console assets bundled into {}", out.display());
            Ok(())
        }
    }
}

/// Find the console's asset bundle: `STOMATOPOD_CONSOLE_ASSETS`, then an
/// `assets` directory beside the binary, then (for source checkouts) a fresh
/// bundle under the data directory.
fn console_assets(data_dir: &std::path::Path) -> Option<stomatopod_app::AssetBundle> {
    use stomatopod_app::AssetBundle;
    if let Ok(dir) = std::env::var("STOMATOPOD_CONSOLE_ASSETS") {
        match AssetBundle::load_dir(&dir) {
            Ok(b) => return Some(b),
            Err(e) => tracing::warn!("STOMATOPOD_CONSOLE_ASSETS={dir}: {e}"),
        }
    }
    if let Ok(b) = AssetBundle::load() {
        return Some(b);
    }
    let out = data_dir.join(".console-assets");
    let bundled = std::env::current_exe()
        .and_then(std::fs::read)
        .and_then(|exe| stomatopod_app::bundle_assets(&exe, &out));
    match bundled {
        Ok(b) => Some(b),
        Err(e) => {
            tracing::error!("could not bundle the console's assets: {e}");
            None
        }
    }
}

/// The whole HTTP app: the REST/ingest/auth router, with the console as the
/// fallback for every other URL (its pages, and its assets under
/// `/_topcoat`). The console sits behind the dashboard session check, which
/// redirects to `/login` without one. Its 303s and pages never pass
/// `build_router`'s `security_headers` layer, so the same headers are applied
/// here: clickjacking protections plus `X-Robots-Tag: noindex, nofollow`.
pub fn app(state: Arc<AppState>, assets: stomatopod_app::AssetBundle) -> axum::Router {
    let console = axum::Router::new()
        .fallback_service(stomatopod_app::service(state.clone(), assets))
        .layer(from_fn_with_state(state.clone(), require_auth))
        .layer(from_fn(security_headers));
    build_router(state).merge(console)
}

async fn serve(cfg: Config) -> Result<()> {
    if cfg.auth.secret_key.is_empty() {
        anyhow::bail!(
            "auth.secret_key must be set. Set STOMATOPOD_AUTH__SECRET_KEY or add it to stomatopod.toml"
        );
    }

    let cfg = Arc::new(cfg);

    // Build storage backend.
    let backend = Arc::new(EmbeddedBackend::open(&cfg.storage).await?);
    let meta: Arc<dyn stomatopod_core::traits::MetaStore> = backend.clone();
    let backend: Arc<dyn stomatopod_core::traits::StorageBackend> = backend;

    // Single-owner appliance: ensure a default org + owner user exist.
    bootstrap_self_hosted(&meta, &cfg).await?;

    // Build ingest channel + batcher
    let (ingest_tx, ingest_rx) = tokio::sync::mpsc::channel(cfg.limits.ingest_channel_size);
    let batcher_backend = backend.clone();
    let batch_size = cfg.limits.ingest_batch_size;
    let flush_ms = cfg.limits.ingest_flush_interval_ms;
    tokio::spawn(async move {
        run_batcher(ingest_rx, batcher_backend, batch_size, flush_ms).await;
    });

    // Geo lookup
    let geo = Arc::new(GeoLookup::new(cfg.geo.mmdb_path.as_deref()));

    // Compute tracker hash for cache-busting
    let tracker_src = include_str!("../../../../assets/tracker.js");
    let tracker_hash = {
        let h = blake3::hash(tracker_src.as_bytes());
        hex::encode(&h.as_bytes()[..8])
    };

    // Analytics alert evaluator: poll enabled alerts once a minute.
    let meta_for_eval = meta.clone();
    let backend_for_eval = backend.clone();
    tokio::spawn(async move {
        alerts::run_analytics_alert_evaluator(
            meta_for_eval,
            backend_for_eval,
            std::time::Duration::from_secs(60),
        )
        .await;
    });

    // Digest notifier + hourly scheduler. Digests post to each site's
    // configured Slack / Telegram / webhook channels.
    let digest_notifier: Arc<dyn DigestNotifier> = Arc::new(digest::ChannelNotifier);
    {
        let meta_for_digest = meta.clone();
        let backend_for_digest = backend.clone();
        let notifier_for_digest = digest_notifier.clone();
        let base_url = cfg.public_base_url().to_string();
        tokio::spawn(async move {
            digest::run_digest_scheduler(
                meta_for_digest,
                backend_for_digest,
                notifier_for_digest,
                base_url,
                std::time::Duration::from_secs(3600),
            )
            .await;
        });
    }

    // Optional retention: prune old partitions once a day.
    let raw_days = raw_metric_retention_days(&cfg.storage);
    if let Some(days) = retention_days(&cfg.storage) {
        let backend_for_retention = backend.clone();
        tokio::spawn(async move {
            run_retention_loop(backend_for_retention, days, raw_days).await;
        });
    } else if let Some(raw) = raw_days {
        let backend_for_retention = backend.clone();
        tokio::spawn(async move {
            run_retention_loop(backend_for_retention, 0, Some(raw)).await;
        });
    }

    let listen_host = cfg.listen.host.clone();
    let listen_port = cfg.listen.port;

    let state = Arc::new(AppState {
        backend,
        meta,
        config: cfg,
        tracker_hash,
        ingest_tx,
        site_cache: Arc::new(DashMap::new()),
        api_key_cache: Arc::new(DashMap::new()),
        geo,
        digest_notifier,
        login_failures: Arc::new(DashMap::new()),
    });

    let assets = console_assets(&state.config.storage.data_dir).ok_or_else(|| {
        anyhow::anyhow!(
            "no console assets. Run `stomatopod bundle-assets --out <dir>` where the binary \
             was built and set STOMATOPOD_CONSOLE_ASSETS=<dir>"
        )
    })?;
    let app = app(state.clone(), assets);

    // PaaS platforms (Cloud Run, Coolify, etc.) assign the
    // listen port via the PORT environment variable; honor it when present.
    // The interface follows IP if set, otherwise the configured host (which
    // defaults to 0.0.0.0). Binding must NOT fall back to loopback here: a
    // process on 127.0.0.1 inside a container is unreachable from the
    // platform's reverse proxy, producing a 502.
    let port = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(listen_port);
    let host = std::env::var("IP").unwrap_or(listen_host);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = TcpListener::bind(addr).await?;
    info!("Stomatopod listening on http://{addr}");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    Ok(())
}

fn load_config(path: &str) -> Result<Config> {
    let cfg = ConfigBuilder::builder()
        .add_source(File::with_name(path).required(false))
        .add_source(
            Environment::with_prefix("STOMATOPOD")
                .prefix_separator("_")
                .separator("__")
                // Coerce env-var strings into their target scalar type
                // (`true` -> bool, `200` -> int), e.g.
                // STOMATOPOD_STORAGE__ALLOW_EPHEMERAL=true.
                // `list_separator` is intentionally left unset so string
                // fields are not split into arrays.
                .try_parsing(true),
        )
        .build()?;
    Ok(cfg.try_deserialize()?)
}

/// Minimum length for the first-boot admin password.
const MIN_ADMIN_PASSWORD_LEN: usize = 12;

/// Ensure a single default org + owner exist (first boot creates them from
/// `STOMATOPOD_ADMIN_PASSWORD` / optional `STOMATOPOD_ADMIN_EMAIL`).
///
/// Public so integration tests can exercise the first-boot path without
/// starting the full HTTP server.
pub async fn bootstrap_self_hosted(
    meta: &Arc<dyn stomatopod_core::traits::MetaStore>,
    _cfg: &Config,
) -> Result<()> {
    use chrono::Utc;
    use stomatopod_core::domain::org::{Organization, Plan, User, UserRole};
    use ulid::Ulid;

    let orgs = meta.list_orgs().await?;
    if !orgs.is_empty() {
        // Self-hosted is a single-org appliance. Extra orgs (manual DB edits)
        // are not used by the API (handlers take the first org); warn so
        // operators know the second org is effectively dead weight.
        if orgs.len() > 1 {
            tracing::warn!(
                org_count = orgs.len(),
                "single-owner appliance expects a single organization; only the first is used"
            );
        }
        return Ok(());
    }

    // First boot: require an explicit admin password. Never ship a known
    // default like "changeme" — empty data dirs on the public internet would
    // otherwise be takeable in one login attempt.
    let password = match std::env::var("STOMATOPOD_ADMIN_PASSWORD") {
        Ok(p) if p.len() >= MIN_ADMIN_PASSWORD_LEN => p,
        Ok(_) => anyhow::bail!(
            "STOMATOPOD_ADMIN_PASSWORD must be at least {MIN_ADMIN_PASSWORD_LEN} characters \
             (first-boot admin user). Generate one with: openssl rand -base64 24"
        ),
        Err(_) => anyhow::bail!(
            "First boot requires STOMATOPOD_ADMIN_PASSWORD (min {MIN_ADMIN_PASSWORD_LEN} chars). \
             Example: export STOMATOPOD_ADMIN_PASSWORD=\"$(openssl rand -base64 24)\". \
             Optional: STOMATOPOD_ADMIN_EMAIL (default admin@localhost)."
        ),
    };
    let email =
        std::env::var("STOMATOPOD_ADMIN_EMAIL").unwrap_or_else(|_| "admin@localhost".into());

    // Create the single default org + owner user for this instance.
    let org = Organization {
        id: Ulid::new(),
        name: "Default Organization".into(),
        slug: "default".into(),
        plan: Plan::SelfHosted,
        created_at: Utc::now(),
    };
    meta.create_org(&org).await?;

    let hash = hash_password(&password)?;
    let user = User {
        id: Ulid::new(),
        org_id: org.id,
        email: email.clone(),
        password_hash: hash,
        role: UserRole::Owner,
        created_at: Utc::now(),
    };
    meta.create_user(&user).await?;

    info!(
        "First-boot: created single-owner org and owner user ({email}). \
         This appliance supports one owner account per instance."
    );
    Ok(())
}

fn hash_password(password: &str) -> Result<String> {
    use argon2::{
        password_hash::{rand_core::OsRng, PasswordHasher, SaltString},
        Argon2,
    };
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("argon2 error: {e}"))?;
    Ok(hash.to_string())
}

/// `Some(days)` when retention is enabled (`days > 0`).
fn retention_days(storage: &StorageConfig) -> Option<u64> {
    if storage.retention_days > 0 {
        Some(storage.retention_days)
    } else {
        None
    }
}

/// `Some(days)` when raw metric points should go sooner than everything
/// else (rollups stay until `retention_days`).
fn raw_metric_retention_days(storage: &StorageConfig) -> Option<u64> {
    let raw = storage.metric_raw_retention_days;
    let all = storage.retention_days;
    (storage.metric_rollups && raw > 0 && (all == 0 || raw < all)).then_some(raw)
}

/// Periodic prune of data older than `retention_days` (`0` skips it) and of
/// raw metric points older than `raw_metric_days`. Runs immediately once at
/// boot, then every 24h.
async fn run_retention_loop(
    backend: Arc<dyn stomatopod_core::traits::StorageBackend>,
    retention_days: u64,
    raw_metric_days: Option<u64>,
) {
    use chrono::{Duration, Utc};
    let interval = std::time::Duration::from_secs(24 * 3600);
    loop {
        if let Some(days) = raw_metric_days {
            let cutoff = Utc::now() - Duration::days(days as i64);
            match backend.prune_raw_metrics_before(cutoff).await {
                Ok(n) if n > 0 => info!(removed = n, days, "pruned old raw metric points"),
                Ok(_) => {}
                Err(e) => tracing::warn!("raw metric prune failed: {e}"),
            }
        }
        if retention_days == 0 {
            tokio::time::sleep(interval).await;
            continue;
        }
        let cutoff = Utc::now() - Duration::days(retention_days as i64);
        match stomatopod_core::traits::StorageBackend::prune_events_before(backend.as_ref(), cutoff)
            .await
        {
            Ok(n) if n > 0 => info!(
                removed = n,
                retention_days,
                cutoff = %cutoff.to_rfc3339(),
                "retention prune removed old event data"
            ),
            Ok(_) => tracing::debug!(
                retention_days,
                cutoff = %cutoff.to_rfc3339(),
                "retention prune: nothing older than cutoff"
            ),
            Err(e) => tracing::warn!("retention prune failed: {e}"),
        }
        tokio::time::sleep(interval).await;
    }
}
