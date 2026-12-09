//! Build the static site from this test binary (which links every page and
//! asset) and check what the Pages deploy relies on.

use std::{fs, path::Path};

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("read {file}: {e}"))
}

#[tokio::test]
async fn builds_every_page_with_head_tags_and_assets() {
    let out = tempfile::tempdir().unwrap();
    let exe = fs::read(std::env::current_exe().unwrap()).unwrap();
    stomatopod_www::build_site(&exe, out.path()).await.unwrap();

    let mut titles = Vec::new();
    for (path, file) in stomatopod_www::STATIC_PAGES {
        let html = read(out.path(), file);
        assert!(html.starts_with("<!DOCTYPE html>"), "{path}");
        assert_eq!(html.matches("<h1").count(), 1, "{path} has one h1");
        assert!(html.contains(r#"<meta name="twitter:card" content="summary_large_image">"#));
        assert!(
            html.contains(
                r#"<meta property="og:image" content="https://stoma.top/assets/og.png">"#
            )
        );
        // The stylesheet the page links ships beside it.
        let css = html
            .split(r#"href="/_topcoat/assets/"#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("{path} links no bundled stylesheet"));
        assert!(
            out.path().join("_topcoat/assets").join(css).is_file(),
            "{css}"
        );
        let title = html
            .split("<title>")
            .nth(1)
            .unwrap()
            .split("</title>")
            .next()
            .unwrap();
        titles.push(title.to_owned());
    }
    titles.sort();
    titles.dedup();
    assert_eq!(
        titles.len(),
        stomatopod_www::STATIC_PAGES.len(),
        "unique titles"
    );

    let home = read(out.path(), "index.html");
    assert!(home.contains("Your events and metrics, on your own box"));
    assert!(home.contains(r#"<link rel="canonical" href="https://stoma.top/">"#));
    assert!(
        home.contains(r#"<script type="application/ld+json">{"@context":"https://schema.org""#)
    );
    assert!(home.contains(r#"<a aria-current="page""#) || home.contains(r#"aria-current="page""#));
    assert!(home.contains(r#"src="/_topcoat/assets/mascot-"#));

    let features = read(out.path(), "features/index.html");
    assert!(features.contains(r#"<link rel="canonical" href="https://stoma.top/features/">"#));
    assert!(!features.contains("application/ld+json"));

    let not_found = read(out.path(), "404/index.html");
    assert!(not_found.contains(r#"<meta name="robots" content="noindex, follow">"#));
    assert!(!not_found.contains(r#"rel="canonical""#));
    assert!(!not_found.contains("og:url"));

    assert_eq!(read(out.path(), "robots.txt"), stomatopod_www::robots_txt());
    assert_eq!(
        read(out.path(), "sitemap.xml"),
        stomatopod_www::sitemap_xml()
    );
    assert!(out.path().join("assets/og.png").is_file());
}

#[tokio::test]
async fn nav_marks_only_the_current_page() {
    let out = tempfile::tempdir().unwrap();
    let exe = fs::read(std::env::current_exe().unwrap()).unwrap();
    stomatopod_www::build_site(&exe, out.path()).await.unwrap();
    let compare = read(out.path(), "compare/index.html");
    assert_eq!(compare.matches(r#"aria-current="page""#).count(), 1);
    let current = compare.split(r#"aria-current="page""#).nth(1).unwrap();
    assert!(current.split("</a>").next().unwrap().ends_with(">Compare"));
    let not_found = read(out.path(), "404/index.html");
    assert!(!not_found.contains("aria-current"));
}
