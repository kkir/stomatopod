//! Read-only SQL over one source's data.

use serde::{Deserialize, Serialize};

/// Default and maximum rows returned by one SQL request.
pub const DEFAULT_SQL_ROWS: usize = 1_000;
pub const MAX_SQL_ROWS: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SqlColumn {
    pub name: String,
    /// Arrow data type, e.g. `Int64`, `Utf8`, `Timestamp(Microsecond, Some("UTC"))`.
    pub data_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SqlQueryResult {
    pub columns: Vec<SqlColumn>,
    /// One JSON object per row, keyed by column name.
    pub rows: Vec<serde_json::Map<String, serde_json::Value>>,
    /// True when the query produced more than the row limit.
    pub truncated: bool,
    pub elapsed_ms: u64,
}
