//! Server-rendered HTML for the login screen. Plain Rust string builders
//! (no template engine) with an inline stylesheet.

/// Minimal HTML escape for interpolated text (element content and double-quoted
/// attribute values). Covers the five characters that matter in those
/// contexts.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// The login page's own stylesheet. It is inline so the page needs nothing
/// from the console (whose assets sit behind auth) and works with no network.
/// The colors match the console's neutral theme, including dark mode.
const LOGIN_CSS: &str = r#"
:root { color-scheme: light dark; --bg: #fff; --fg: #0a0a0a; --muted: #737373;
  --border: #e5e5e5; --primary: #171717; --primary-fg: #fafafa; --danger: #dc2626; }
@media (prefers-color-scheme: dark) {
  :root { --bg: #0a0a0a; --fg: #fafafa; --muted: #a3a3a3; --border: #262626;
    --primary: #e5e5e5; --primary-fg: #171717; --danger: #f87171; }
}
* { box-sizing: border-box; }
body { margin: 0; min-height: 100vh; display: grid; place-items: center; padding: 16px;
  background: var(--bg); color: var(--fg);
  font: 14px/1.5 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif; }
form { width: 100%; max-width: 22rem; display: grid; gap: 16px; padding: 24px;
  border: 1px solid var(--border); border-radius: 12px; }
.brand { font-weight: 600; letter-spacing: -0.01em; }
h1 { margin: 0; font-size: 1.5rem; font-weight: 600; letter-spacing: -0.02em; }
.field { display: grid; gap: 6px; }
label { font-weight: 500; }
input { height: 36px; padding: 0 12px; border: 1px solid var(--border); border-radius: 6px;
  background: transparent; color: inherit; font: inherit; }
input:focus-visible, button:focus-visible { outline: 2px solid var(--fg); outline-offset: 2px; }
button { height: 36px; border: 0; border-radius: 6px; background: var(--primary);
  color: var(--primary-fg); font: inherit; font-weight: 500; cursor: pointer; }
.error { margin: 0; color: var(--danger); }
.foot { margin: 0; color: var(--muted); font-size: 12px; }
"#;

/// The login screen. `error` renders the invalid-credentials notice when present.
pub fn login_page(error: Option<&str>) -> String {
    let error_html = match error {
        Some(msg) => format!(r#"<p class="error" role="alert">{}</p>"#, escape(msg)),
        None => String::new(),
    };
    format!(
        r#"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <meta name="robots" content="noindex, nofollow" />
    <title>Sign in - Stomatopod</title>
    <style>{LOGIN_CSS}</style>
  </head>
  <body>
    <form method="post" action="/login">
      <div class="brand">Stomatopod</div>
      <h1>Sign in</h1>
      {error_html}
      <div class="field">
        <label for="email">Email</label>
        <input id="email" type="email" name="email" required autofocus autocomplete="email" />
      </div>
      <div class="field">
        <label for="password">Password</label>
        <input id="password" type="password" name="password" required autocomplete="current-password" />
      </div>
      <button type="submit">Sign in</button>
      <p class="foot">Self-hosted, AGPL-3.0.</p>
    </form>
  </body>
</html>"#,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_page_includes_robots_meta() {
        let html = login_page(None);
        assert!(
            html.contains(r#"<meta name="robots" content="noindex, nofollow""#),
            "login head should noindex: {html}"
        );
        let error_html = login_page(Some("Invalid credentials"));
        assert!(
            error_html.contains(r#"<meta name="robots" content="noindex, nofollow""#),
            "error re-render should still noindex"
        );
    }
}
