//! The Stomatopod console: a server-rendered [Topcoat](https://github.com/tokio-rs/topcoat)
//! app mounted under `/console`.
//!
//! Pages read storage directly through [`AppState`]; there is no client-side
//! API layer. The surrounding axum server checks the dashboard session on
//! every console URL (pages and assets under `/_topcoat`) and redirects to
//! `/login` without one; [`dashboard_only`] refuses anything that didn't pass
//! that check, so the console can't be mounted without it by mistake.

use std::{path::Path, sync::Arc};

use stomatopod_api::{middleware::auth::Principal, state::AppState};
use topcoat::{
    Result,
    asset::{Bundler, BundlerConfig, RouterBuilderAssetExt},
    context::Cx,
    router::{
        Body, Next, Router, RouterBuilderDiscoverExt, error::forbidden, layer, module_router,
        request, response::Response, tower::TowerService,
    },
    runtime::RuntimeLayer,
};

pub use topcoat::asset::AssetBundle;

mod chart;
mod components;
mod console;
mod data;

/// Where the console is mounted; every page URL starts with this.
pub const MOUNT: &str = "/console";

/// Only dashboard users may use the console. The axum auth middleware records
/// who it admitted as a [`Principal`] request extension; a request without
/// one never passed it, and API keys are never dashboard users.
#[layer]
async fn dashboard_only(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response> {
    match request::extensions(cx).get::<Principal>() {
        Some(p) if p.is_dashboard() => next.run(cx, body).await,
        _ => Err(forbidden().into()),
    }
}

/// Build the console router. `assets` must come from [`bundle_assets`] run on
/// the same binary.
pub fn router(state: Arc<AppState>, assets: AssetBundle) -> Router {
    module_router!()
        .discover()
        .with(state)
        .assets(assets)
        .layer(RuntimeLayer::new())
        .build()
}

/// The console as a tower service, for mounting in the axum server.
pub fn service(state: Arc<AppState>, assets: AssetBundle) -> TowerService {
    TowerService::new(router(state, assets))
}

/// Copy every asset this binary references (stylesheet, runtime script,
/// vendored scripts) into `out_dir` and load the result. Run it at build or
/// packaging time, where the source files still exist; at runtime, load the
/// directory with [`AssetBundle::load_dir`].
pub fn bundle_assets(binary: &[u8], out_dir: &Path) -> std::io::Result<AssetBundle> {
    // The cache only holds remote downloads; the console references none.
    let config = BundlerConfig::new().cache_dir(std::env::temp_dir().join("stomatopod-assets"));
    Bundler::new(&config)
        .bundle(binary, out_dir)
        .map_err(std::io::Error::other)?;
    AssetBundle::load_dir(out_dir)
}
