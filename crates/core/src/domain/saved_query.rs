//! A named SQL query kept against one source, so it can be re-run by name
//! from the API, the CLI, or (later) a dashboard panel or alert.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Longest saved-query name.
pub const MAX_SAVED_QUERY_NAME: usize = 100;
/// Longest SQL text a saved query may hold.
pub const MAX_SAVED_QUERY_SQL: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedQuery {
    pub id: Ulid,
    pub site_id: Ulid,
    /// Unique per source; `[A-Za-z0-9._-]`, so it is usable in URLs and shells.
    pub name: String,
    pub sql: String,
    pub description: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Check a saved-query name: 1..=100 chars of `[A-Za-z0-9._-]`.
pub fn validate_saved_query_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_SAVED_QUERY_NAME {
        return Err(format!(
            "name must be 1 to {MAX_SAVED_QUERY_NAME} characters"
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("name may only contain letters, digits, '.', '_' and '-'".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(validate_saved_query_name("daily-signups_v2.1").is_ok());
        assert!(validate_saved_query_name("").is_err());
        assert!(validate_saved_query_name("has space").is_err());
        assert!(validate_saved_query_name(&"x".repeat(101)).is_err());
    }
}
