//! `stomatopod-www build [--out DIR]` writes the static marketing site
//! (default `target/www`); `stomatopod-www serve [--addr ADDR]` previews it
//! on a local server (default `127.0.0.1:8081`).

use std::path::PathBuf;

const USAGE: &str = "usage: stomatopod-www build [--out DIR] | serve [--addr ADDR]";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let exe = std::fs::read(std::env::current_exe()?)?;
    match args.first().map(String::as_str) {
        Some("build") => {
            let out = flag("--out").map_or_else(default_out, PathBuf::from);
            stomatopod_www::build_site(&exe, &out).await?;
            println!("Wrote the marketing site to {}", out.display());
        }
        Some("serve") => {
            let addr = flag("--addr").unwrap_or_else(|| "127.0.0.1:8081".into());
            let bundle = std::env::temp_dir().join("stomatopod-www-serve");
            let assets = stomatopod_www::bundle_assets(&exe, &bundle)?;
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            println!("Serving the marketing site at http://{addr}");
            topcoat::serve(listener, stomatopod_www::router(assets)).await?;
        }
        _ => anyhow::bail!(USAGE),
    }
    Ok(())
}

/// `target/www` in the workspace.
fn default_out() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/www")
}
