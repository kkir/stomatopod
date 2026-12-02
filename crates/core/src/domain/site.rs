use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// What kind of producer a source is. Decides which ingest paths make sense
/// and which default reports the dashboard shows; storage is the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// A website measured by the cookieless browser tracker.
    #[default]
    Web,
    /// A backend, script or app sending events and metrics over the HTTP API.
    Http,
    /// OpenTelemetry metrics (OTLP).
    Otlp,
    /// Data loaded from files (CSV, NDJSON).
    File,
}

impl SourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceKind::Web => "web",
            SourceKind::Http => "http",
            SourceKind::Otlp => "otlp",
            SourceKind::File => "file",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "web" => Some(SourceKind::Web),
            "http" => Some(SourceKind::Http),
            "otlp" => Some(SourceKind::Otlp),
            "file" => Some(SourceKind::File),
            _ => None,
        }
    }
}

/// A data source: anything that sends events or metrics. Historically a
/// "site"; the struct keeps that name until the API and UI are renamed.
pub type Source = Site;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Site {
    pub id: Ulid,
    pub org_id: Ulid,
    /// Source kind. Defaults to `web` for rows written before sources existed.
    #[serde(default)]
    pub kind: SourceKind,
    /// Primary domain without scheme, e.g. "example.com". Empty for non-web
    /// sources.
    pub domain: String,
    pub name: String,
    /// IANA timezone, e.g. "America/New_York". Used for session boundary.
    pub timezone: String,
    /// Write-only key embedded in the tracking snippet.
    pub public_key: String,
    pub created_at: DateTime<Utc>,
    pub is_active: bool,
}
