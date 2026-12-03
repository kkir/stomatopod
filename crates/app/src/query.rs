//! Query strings of the analytics pages.
//!
//! Range, comparison and filters live in the URL, so every view can be
//! bookmarked and every link (a range tab, a breakdown row, a filter's
//! remove button) is a plain `<a>` built from the current parameters with
//! one change. The format is the one the JSON API reads:
//! `range=30d&from=…&to=…&compare=1&filter=field:op:value` (repeatable).

use topcoat::{context::Cx, router::request};

pub mod series;

/// The current URL's query parameters, in order, decoded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Params(Vec<(String, String)>);

impl Params {
    pub fn current(cx: &Cx) -> Self {
        Self::parse(request::uri(cx).query().unwrap_or(""))
    }

    pub fn parse(query: &str) -> Self {
        Self(
            query
                .split('&')
                .filter(|p| !p.is_empty())
                .map(|pair| {
                    let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                    (percent_decode(k), percent_decode(v))
                })
                .collect(),
        )
    }

    /// The first value of `key`, if not empty.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, v)| k == key && !v.is_empty())
            .map(|(_, v)| v.as_str())
    }

    /// True when `key` is present, even if empty.
    pub fn has(&self, key: &str) -> bool {
        self.0.iter().any(|(k, _)| k == key)
    }

    /// The parameters as `(key, value)` pairs.
    pub fn pairs(&self) -> &[(String, String)] {
        &self.0
    }

    /// Every non-empty value of `key`.
    pub fn all(&self, key: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|(k, v)| k == key && !v.is_empty())
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// A copy with `key` set to `value` (or removed when `value` is empty).
    pub fn with(&self, key: &str, value: &str) -> Self {
        let mut out = self.without(key);
        if !value.is_empty() {
            out.0.push((key.into(), value.into()));
        }
        out
    }

    /// A copy without `key`.
    pub fn without(&self, key: &str) -> Self {
        Self(self.0.iter().filter(|(k, _)| k != key).cloned().collect())
    }

    /// A copy with one more `key=value`, unless that pair is already there.
    pub fn plus(&self, key: &str, value: &str) -> Self {
        let mut out = self.clone();
        if !out.0.iter().any(|(k, v)| k == key && v == value) {
            out.0.push((key.into(), value.into()));
        }
        out
    }

    /// A copy without the pair `key=value`.
    pub fn minus(&self, key: &str, value: &str) -> Self {
        Self(
            self.0
                .iter()
                .filter(|(k, v)| !(k == key && v == value))
                .cloned()
                .collect(),
        )
    }

    /// Only the parameters the JSON API reads.
    pub fn api(&self) -> Self {
        Self(
            self.0
                .iter()
                .filter(|(k, _)| {
                    matches!(k.as_str(), "range" | "from" | "to" | "compare" | "filter")
                })
                .cloned()
                .collect(),
        )
    }

    /// `path`, followed by these parameters if there are any.
    pub fn href(&self, path: &str) -> String {
        let qs = self.to_string();
        if qs.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{qs}")
        }
    }
}

impl std::fmt::Display for Params {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut first = true;
        for (k, v) in &self.0 {
            if !first {
                f.write_str("&")?;
            }
            first = false;
            write!(f, "{}={}", percent_encode(k), percent_encode(v))?;
        }
        Ok(())
    }
}

/// The range, comparison and filters of an analytics view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DashQuery {
    pub range: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub compare: bool,
    pub filters: Vec<String>,
}

impl DashQuery {
    pub fn from_params(p: &Params) -> Self {
        Self {
            range: p.get("range").map(str::to_string),
            from: p.get("from").map(str::to_string),
            to: p.get("to").map(str::to_string),
            compare: matches!(p.get("compare"), Some("1" | "true" | "on")),
            filters: p.all("filter"),
        }
    }

    /// True when a custom from/to window is set (it overrides `range`).
    pub fn is_custom_range(&self) -> bool {
        self.from.is_some() && self.to.is_some()
    }
}

/// Fields a filter can match, with their labels.
pub const FILTER_FIELDS: [(&str, &str); 12] = [
    ("url", "Page"),
    ("referrer", "Referrer"),
    ("country", "Country"),
    ("region", "Region"),
    ("browser", "Browser"),
    ("os", "OS"),
    ("device_type", "Device"),
    ("utm_source", "UTM source"),
    ("utm_medium", "UTM medium"),
    ("utm_campaign", "UTM campaign"),
    ("utm_term", "UTM term"),
    ("utm_content", "UTM content"),
];

/// Filter operators, with their labels.
pub const FILTER_OPS: [(&str, &str); 4] = [
    ("eq", "is"),
    ("not_eq", "is not"),
    ("contains", "contains"),
    ("starts_with", "starts with"),
];

/// A filter token (`field:op:value`) as a short label, e.g. `Country is US`.
pub fn humanize_filter(token: &str) -> String {
    let mut parts = token.splitn(3, ':');
    let field = parts.next().unwrap_or(token);
    let op = parts.next().unwrap_or("eq");
    let value = parts.next().unwrap_or("");
    let field_label = FILTER_FIELDS
        .iter()
        .chain(&[("event_name", "Event")])
        .find(|(k, _)| *k == field)
        .map_or(field, |(_, l)| l);
    let op_label = FILTER_OPS
        .iter()
        .find(|(k, _)| *k == op)
        .map_or(op, |(_, l)| l);
    if value.is_empty() {
        format!("{field_label} {op_label}")
    } else {
        format!("{field_label} {op_label} {value}")
    }
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => match s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                Some(byte) => {
                    out.push(byte);
                    i += 3;
                }
                None => {
                    out.push(b'%');
                    i += 1;
                }
            },
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b'/' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let p =
            Params::parse("range=30d&compare=1&filter=browser:eq:Firefox&filter=url:eq:%2Fa%20b");
        let q = DashQuery::from_params(&p);
        assert_eq!(q.range.as_deref(), Some("30d"));
        assert!(q.compare);
        assert_eq!(q.filters, ["browser:eq:Firefox", "url:eq:/a b"]);
        assert_eq!(Params::parse(&p.to_string()), p);
    }

    #[test]
    fn edits() {
        let p = Params::parse("range=7d&filter=a:eq:1&pages=entry");
        assert_eq!(p.with("range", "30d").get("range"), Some("30d"));
        assert_eq!(p.with("range", "").get("range"), None);
        assert_eq!(
            p.minus("filter", "a:eq:1").all("filter"),
            Vec::<String>::new()
        );
        assert_eq!(p.plus("filter", "a:eq:1").all("filter").len(), 1);
        assert_eq!(p.api().to_string(), "range=7d&filter=a:eq:1");
        assert_eq!(Params::default().href("/x"), "/x");
    }

    #[test]
    fn humanizes() {
        assert_eq!(humanize_filter("country:eq:US"), "Country is US");
        assert_eq!(
            humanize_filter("url:starts_with:/blog"),
            "Page starts with /blog"
        );
        assert_eq!(humanize_filter("event_name:eq:signup"), "Event is signup");
    }
}
