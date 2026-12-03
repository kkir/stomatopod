//! The Stomatopod console: the server-rendered [Topcoat](https://github.com/tokio-rs/topcoat)
//! dashboard, served at `/`.
//!
//! Pages read storage directly through [`AppState`]. Where the JSON API
//! already owns the rules (validation, defaults, side effects such as
//! starter alerts), pages call its handlers in-process through [`api`]
//! instead of duplicating them. There is no client-side data layer.
//!
//! The surrounding axum server checks the dashboard session on every console
//! URL (pages and assets under `/_topcoat`) and redirects to `/login` without
//! one; `console::dashboard_only` refuses anything that didn't pass that
//! check, so the console can't be mounted without it by mistake.

use std::{path::Path, sync::Arc};

use stomatopod_api::state::AppState;
use topcoat::{
    asset::{Bundler, BundlerConfig, RouterBuilderAssetExt},
    router::{Router, RouterBuilderDiscoverExt, tower::TowerService},
    runtime::RuntimeLayer,
};

pub use topcoat::asset::AssetBundle;

mod analytics;
mod api;
mod chart;
mod components;
mod console;
mod data;
mod query;

/// Build the console router. `assets` must come from [`bundle_assets`] run on
/// the same binary.
pub fn router(state: Arc<AppState>, assets: AssetBundle) -> Router {
    console::routes()
        .discover()
        .with(api::Api::new(state.clone()))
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
