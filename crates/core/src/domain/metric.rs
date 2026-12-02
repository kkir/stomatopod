//! Numeric time-series samples: the second core data type next to events.
//!
//! A metric point is one sample of a named series. Series are identified by
//! `(source_id, name, tags)`; tags are free-form string pairs such as
//! `host=web-1` or `device=pump-7`.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Maximum length of a metric name.
pub const MAX_METRIC_NAME_LEN: usize = 200;
/// Maximum number of tags on a single point.
pub const MAX_TAGS_PER_POINT: usize = 32;
/// Maximum length of a tag key or value.
pub const MAX_TAG_LEN: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    /// Which source produced this sample.
    pub source_id: Ulid,
    /// Series name, e.g. `cpu.usage` or `pump.pressure_kpa`.
    pub name: String,
    pub timestamp: DateTime<Utc>,
    pub value: f64,
    /// Sorted map so the serialized form is canonical (stable series key).
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

/// Why a metric point was rejected at ingest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetricValidationError {
    EmptyName,
    NameTooLong,
    BadNameChar(char),
    NonFiniteValue,
    TooManyTags,
    TagTooLong,
    EmptyTagKey,
}

impl std::fmt::Display for MetricValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyName => f.write_str("metric name is empty"),
            Self::NameTooLong => write!(f, "metric name longer than {MAX_METRIC_NAME_LEN} chars"),
            Self::BadNameChar(c) => write!(
                f,
                "metric name has invalid character {c:?} (allowed: letters, digits, . _ - / :)"
            ),
            Self::NonFiniteValue => f.write_str("value must be a finite number"),
            Self::TooManyTags => write!(f, "more than {MAX_TAGS_PER_POINT} tags"),
            Self::TagTooLong => write!(f, "tag key or value longer than {MAX_TAG_LEN} chars"),
            Self::EmptyTagKey => f.write_str("tag key is empty"),
        }
    }
}

/// True for characters allowed in metric names.
pub fn is_metric_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':')
}

impl MetricPoint {
    pub fn validate(&self) -> Result<(), MetricValidationError> {
        validate_metric_name(&self.name)?;
        if !self.value.is_finite() {
            return Err(MetricValidationError::NonFiniteValue);
        }
        if self.tags.len() > MAX_TAGS_PER_POINT {
            return Err(MetricValidationError::TooManyTags);
        }
        for (k, v) in &self.tags {
            if k.is_empty() {
                return Err(MetricValidationError::EmptyTagKey);
            }
            if k.len() > MAX_TAG_LEN || v.len() > MAX_TAG_LEN {
                return Err(MetricValidationError::TagTooLong);
            }
        }
        Ok(())
    }

    /// Canonical JSON encoding of the tag set (sorted keys). Used as the
    /// stored series key so identical tag sets always compare equal.
    pub fn tags_json(&self) -> String {
        serde_json::to_string(&self.tags).unwrap_or_else(|_| "{}".into())
    }
}

pub fn validate_metric_name(name: &str) -> Result<(), MetricValidationError> {
    if name.is_empty() {
        return Err(MetricValidationError::EmptyName);
    }
    if name.len() > MAX_METRIC_NAME_LEN {
        return Err(MetricValidationError::NameTooLong);
    }
    if let Some(c) = name.chars().find(|c| !is_metric_name_char(*c)) {
        return Err(MetricValidationError::BadNameChar(c));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(name: &str, value: f64) -> MetricPoint {
        MetricPoint {
            source_id: Ulid::new(),
            name: name.into(),
            timestamp: Utc::now(),
            value,
            tags: BTreeMap::new(),
        }
    }

    #[test]
    fn validates_names_and_values() {
        assert!(point("cpu.usage", 1.0).validate().is_ok());
        assert!(point("ns/pump-7:pressure_kpa", 1.0).validate().is_ok());
        assert_eq!(
            point("", 1.0).validate(),
            Err(MetricValidationError::EmptyName)
        );
        assert_eq!(
            point("cpu usage", 1.0).validate(),
            Err(MetricValidationError::BadNameChar(' '))
        );
        assert_eq!(
            point("x'; DROP", 1.0).validate(),
            Err(MetricValidationError::BadNameChar('\''))
        );
        assert_eq!(
            point("cpu", f64::NAN).validate(),
            Err(MetricValidationError::NonFiniteValue)
        );
    }

    #[test]
    fn tags_json_is_canonical() {
        let mut a = point("m", 1.0);
        a.tags.insert("z".into(), "1".into());
        a.tags.insert("a".into(), "2".into());
        assert_eq!(a.tags_json(), r#"{"a":"2","z":"1"}"#);
    }
}
