//! The Stomatopod marketing site (stoma.top).
//!
//! The pages are a [Topcoat](https://github.com/tokio-rs/topcoat) router, the
//! same stack as the console in `stomatopod-app`, styled with Tailwind. For
//! GitHub Pages, [`build_site`] renders every page in-process and writes plain
//! HTML plus the bundled assets (stylesheet, images) to a directory, so the
//! site ships with no client-side framework. The mascot's scroll swim is a CSS
//! scroll-driven animation.

use std::path::Path;

use http_body_util::BodyExt;
use topcoat::{
    asset::{AssetBundle, Bundler, BundlerConfig, RouterBuilderAssetExt},
    router::{Body, Router, StatusCode},
};

mod components;
mod pages;
pub mod seo;

pub use seo::{PUBLIC_PAGES, PageMeta, SITE_ORIGIN, robots_txt, sitemap_xml};

/// Where Topcoat serves bundled assets; the static site keeps the same path.
const ASSETS_PATH: &str = "_topcoat/assets";

/// Pages to pre-render: `(URL path, file under the output directory)`.
///
/// The 404 page renders to `404/index.html`; the Pages artifact step turns it
/// into root `404.html` (see `scripts/prepare-www-artifact.sh`).
pub const STATIC_PAGES: &[(&str, &str)] = &[
    ("/", "index.html"),
    ("/features/", "features/index.html"),
    ("/compare/", "compare/index.html"),
    ("/get-started/", "get-started/index.html"),
    ("/404/", "404/index.html"),
];

/// The marketing site's router. `assets` must come from [`bundle_assets`] run
/// on the same binary.
pub fn router(assets: AssetBundle) -> Router {
    pages::routes().assets(assets).build()
}

/// Copy every asset this binary references (stylesheet, images) into
/// `out_dir` and load the result.
pub fn bundle_assets(binary: &[u8], out_dir: &Path) -> anyhow::Result<AssetBundle> {
    // The cache only holds remote downloads; the site references none.
    let config = BundlerConfig::new().cache_dir(std::env::temp_dir().join("stomatopod-www-assets"));
    Bundler::new(&config)
        .bundle(binary, out_dir)
        .map_err(|e| anyhow::anyhow!("bundling assets: {e}"))?;
    Ok(AssetBundle::load_dir(out_dir)?)
}

/// Render one page of `router` to HTML.
pub async fn render(router: &Router, path: &str) -> anyhow::Result<String> {
    let request = http::Request::get(path).body(Body::empty())?;
    let response = router.handle(request).await;
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|e| anyhow::anyhow!("reading {path}: {e}"))?
        .to_bytes();
    let body = String::from_utf8(body.to_vec())?;
    anyhow::ensure!(
        status == StatusCode::OK,
        "GET {path} returned {status}: {body}"
    );
    Ok(body)
}

/// Write the static site into `out`: every page in [`STATIC_PAGES`], the
/// bundled assets under `/_topcoat/assets`, and the crawl files and share
/// image from `public/`. `binary` is this program's executable, which the
/// asset bundler scans for the assets it references.
pub async fn build_site(binary: &[u8], out: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(out)?;
    let bundle = tempfile::tempdir()?;
    let bundle_dir = bundle.path();
    let assets = bundle_assets(binary, bundle_dir)?;
    let router = router(assets);

    for (path, file) in STATIC_PAGES {
        let html = render(&router, path).await?;
        let dest = out.join(file);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, html)?;
    }

    // The bundle directory also holds its manifest, which only the server
    // needs; ship the asset files alone.
    let assets_out = out.join(ASSETS_PATH);
    std::fs::create_dir_all(&assets_out)?;
    for entry in std::fs::read_dir(bundle_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_file() && name != "manifest.toml" {
            std::fs::copy(entry.path(), assets_out.join(&name))?;
        }
    }

    let public = Path::new(env!("CARGO_MANIFEST_DIR")).join("public");
    std::fs::write(out.join("robots.txt"), robots_txt())?;
    std::fs::write(out.join("sitemap.xml"), sitemap_xml())?;
    std::fs::create_dir_all(out.join("assets"))?;
    std::fs::copy(public.join("assets/og.png"), out.join("assets/og.png"))?;
    // Pages deploys from an artifact without Jekyll, but say so explicitly so
    // `_topcoat/` is never dropped as a Jekyll-private directory.
    std::fs::write(out.join(".nojekyll"), "")?;
    Ok(())
}
