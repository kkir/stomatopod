//! OTLP/HTTP metrics: decode an `ExportMetricsServiceRequest` (protobuf or
//! JSON) and flatten it into [`MetricPoint`]s.
//!
//! Only the subset of the OpenTelemetry metrics schema that Stomatopod uses
//! is modelled. The messages below keep the official field numbers, so
//! protobuf from any OTLP exporter decodes as-is, and unknown fields are
//! skipped. `oneof` groups are written as separate optional fields, which is
//! wire-compatible. The same structs read OTLP/JSON (lowerCamelCase keys,
//! 64-bit integers as numbers or strings).
//!
//! Mapping:
//! - Gauge and Sum points become one point each, named after the metric.
//!   Cumulative sums are stored as reported (running totals).
//! - Histograms and exponential histograms become `<name>.count`,
//!   `<name>.sum`, and `<name>.min` / `<name>.max` when present.
//! - Summaries become `<name>.count`, `<name>.sum`, and one `<name>` point
//!   per quantile tagged `quantile=<q>`.
//! - Tags are the data point attributes plus a few identifying resource
//!   attributes ([`RESOURCE_TAGS`]); data point attributes win on clashes.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use prost::Message;
use serde::{Deserialize, Deserializer, Serialize};
use ulid::Ulid;

use stomatopod_core::domain::metric::{MetricPoint, MAX_TAGS_PER_POINT, MAX_TAG_LEN};

/// Resource attributes copied onto every point as tags.
pub const RESOURCE_TAGS: &[&str] = &[
    "service.name",
    "service.namespace",
    "service.instance.id",
    "service.version",
    "host.name",
    "deployment.environment",
    "deployment.environment.name",
];

/// Data point flag: the point carries no value (a staleness marker).
const FLAG_NO_RECORDED_VALUE: u32 = 1;

// ---- Messages ----

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportMetricsServiceRequest {
    #[prost(message, repeated, tag = "1")]
    pub resource_metrics: Vec<ResourceMetrics>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResourceMetrics {
    #[prost(message, optional, tag = "1")]
    pub resource: Option<Resource>,
    #[prost(message, repeated, tag = "2")]
    pub scope_metrics: Vec<ScopeMetrics>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Resource {
    #[prost(message, repeated, tag = "1")]
    pub attributes: Vec<KeyValue>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScopeMetrics {
    #[prost(message, repeated, tag = "2")]
    pub metrics: Vec<Metric>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Metric {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(message, optional, tag = "5")]
    pub gauge: Option<Gauge>,
    #[prost(message, optional, tag = "7")]
    pub sum: Option<Sum>,
    #[prost(message, optional, tag = "9")]
    pub histogram: Option<Histogram>,
    #[prost(message, optional, tag = "10")]
    pub exponential_histogram: Option<ExponentialHistogram>,
    #[prost(message, optional, tag = "11")]
    pub summary: Option<Summary>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Gauge {
    #[prost(message, repeated, tag = "1")]
    pub data_points: Vec<NumberDataPoint>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sum {
    #[prost(message, repeated, tag = "1")]
    pub data_points: Vec<NumberDataPoint>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Histogram {
    #[prost(message, repeated, tag = "1")]
    pub data_points: Vec<HistogramDataPoint>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExponentialHistogram {
    #[prost(message, repeated, tag = "1")]
    pub data_points: Vec<ExponentialHistogramDataPoint>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Summary {
    #[prost(message, repeated, tag = "1")]
    pub data_points: Vec<SummaryDataPoint>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NumberDataPoint {
    #[prost(message, repeated, tag = "7")]
    pub attributes: Vec<KeyValue>,
    #[prost(fixed64, tag = "3")]
    #[serde(deserialize_with = "de_u64")]
    pub time_unix_nano: u64,
    #[prost(double, optional, tag = "4")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub as_double: Option<f64>,
    #[prost(sfixed64, optional, tag = "6")]
    #[serde(deserialize_with = "de_opt_i64")]
    pub as_int: Option<i64>,
    #[prost(uint32, tag = "8")]
    pub flags: u32,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistogramDataPoint {
    #[prost(message, repeated, tag = "9")]
    pub attributes: Vec<KeyValue>,
    #[prost(fixed64, tag = "3")]
    #[serde(deserialize_with = "de_u64")]
    pub time_unix_nano: u64,
    #[prost(fixed64, tag = "4")]
    #[serde(deserialize_with = "de_u64")]
    pub count: u64,
    #[prost(double, optional, tag = "5")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub sum: Option<f64>,
    #[prost(uint32, tag = "10")]
    pub flags: u32,
    #[prost(double, optional, tag = "11")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub min: Option<f64>,
    #[prost(double, optional, tag = "12")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub max: Option<f64>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExponentialHistogramDataPoint {
    #[prost(message, repeated, tag = "1")]
    pub attributes: Vec<KeyValue>,
    #[prost(fixed64, tag = "3")]
    #[serde(deserialize_with = "de_u64")]
    pub time_unix_nano: u64,
    #[prost(fixed64, tag = "4")]
    #[serde(deserialize_with = "de_u64")]
    pub count: u64,
    #[prost(double, optional, tag = "5")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub sum: Option<f64>,
    #[prost(uint32, tag = "10")]
    pub flags: u32,
    #[prost(double, optional, tag = "12")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub min: Option<f64>,
    #[prost(double, optional, tag = "13")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub max: Option<f64>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SummaryDataPoint {
    #[prost(message, repeated, tag = "7")]
    pub attributes: Vec<KeyValue>,
    #[prost(fixed64, tag = "3")]
    #[serde(deserialize_with = "de_u64")]
    pub time_unix_nano: u64,
    #[prost(fixed64, tag = "4")]
    #[serde(deserialize_with = "de_u64")]
    pub count: u64,
    #[prost(double, tag = "5")]
    #[serde(deserialize_with = "de_f64")]
    pub sum: f64,
    #[prost(message, repeated, tag = "6")]
    pub quantile_values: Vec<ValueAtQuantile>,
    #[prost(uint32, tag = "8")]
    pub flags: u32,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ValueAtQuantile {
    #[prost(double, tag = "1")]
    #[serde(deserialize_with = "de_f64")]
    pub quantile: f64,
    #[prost(double, tag = "2")]
    #[serde(deserialize_with = "de_f64")]
    pub value: f64,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyValue {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(message, optional, tag = "2")]
    pub value: Option<AnyValue>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AnyValue {
    #[prost(string, optional, tag = "1")]
    pub string_value: Option<String>,
    #[prost(bool, optional, tag = "2")]
    pub bool_value: Option<bool>,
    #[prost(int64, optional, tag = "3")]
    #[serde(deserialize_with = "de_opt_i64")]
    pub int_value: Option<i64>,
    #[prost(double, optional, tag = "4")]
    #[serde(deserialize_with = "de_opt_f64")]
    pub double_value: Option<f64>,
    #[prost(message, optional, tag = "5")]
    pub array_value: Option<ArrayValue>,
    #[prost(message, optional, tag = "6")]
    pub kvlist_value: Option<KeyValueList>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ArrayValue {
    #[prost(message, repeated, tag = "1")]
    pub values: Vec<AnyValue>,
}

#[derive(Clone, PartialEq, Message, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyValueList {
    #[prost(message, repeated, tag = "1")]
    pub values: Vec<KeyValue>,
}

/// `ExportMetricsServiceResponse`, sent back to the exporter.
#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportMetricsServiceResponse {
    #[prost(message, optional, tag = "1")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_success: Option<ExportMetricsPartialSuccess>,
}

#[derive(Clone, PartialEq, Message, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportMetricsPartialSuccess {
    #[prost(int64, tag = "1")]
    pub rejected_data_points: i64,
    #[prost(string, tag = "2")]
    pub error_message: String,
}

// ---- JSON number helpers (proto3 JSON writes 64-bit ints as strings) ----

#[derive(Deserialize)]
#[serde(untagged)]
enum NumOrString {
    I(i64),
    U(u64),
    F(f64),
    S(String),
}

impl NumOrString {
    fn f64(self) -> Option<f64> {
        match self {
            NumOrString::I(n) => Some(n as f64),
            NumOrString::U(n) => Some(n as f64),
            NumOrString::F(f) => Some(f),
            NumOrString::S(s) => match s.as_str() {
                "NaN" => Some(f64::NAN),
                "Infinity" => Some(f64::INFINITY),
                "-Infinity" => Some(f64::NEG_INFINITY),
                _ => s.parse().ok(),
            },
        }
    }
    fn i64(self) -> Option<i64> {
        match self {
            NumOrString::I(n) => Some(n),
            NumOrString::U(n) => i64::try_from(n).ok(),
            NumOrString::F(f) if f.fract() == 0.0 => Some(f as i64),
            NumOrString::F(_) => None,
            NumOrString::S(s) => s.parse().ok(),
        }
    }
    fn u64(self) -> Option<u64> {
        match self {
            NumOrString::I(n) => u64::try_from(n).ok(),
            NumOrString::U(n) => Some(n),
            NumOrString::F(f) if f.fract() == 0.0 && f >= 0.0 => Some(f as u64),
            NumOrString::F(_) => None,
            NumOrString::S(s) => s.parse().ok(),
        }
    }
}

fn invalid<E: serde::de::Error>(what: &str) -> E {
    E::custom(format!("expected {what} as a number or numeric string"))
}

fn de_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    match Option::<NumOrString>::deserialize(d)? {
        None => Ok(0),
        Some(v) => v.u64().ok_or_else(|| invalid("an unsigned integer")),
    }
}

fn de_f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    match Option::<NumOrString>::deserialize(d)? {
        None => Ok(0.0),
        Some(v) => v.f64().ok_or_else(|| invalid("a double")),
    }
}

fn de_opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    match Option::<NumOrString>::deserialize(d)? {
        None => Ok(None),
        Some(v) => v.f64().map(Some).ok_or_else(|| invalid("a double")),
    }
}

fn de_opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    match Option::<NumOrString>::deserialize(d)? {
        None => Ok(None),
        Some(v) => v.i64().map(Some).ok_or_else(|| invalid("an integer")),
    }
}

// ---- Decoding ----

/// How the request body is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtlpEncoding {
    Protobuf,
    Json,
}

impl OtlpEncoding {
    /// From a `Content-Type` header; `None` for anything else.
    pub fn from_content_type(ct: &str) -> Option<Self> {
        let ct = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match ct.as_str() {
            "application/x-protobuf" | "application/protobuf" => Some(Self::Protobuf),
            "application/json" => Some(Self::Json),
            _ => None,
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Protobuf => "application/x-protobuf",
            Self::Json => "application/json",
        }
    }
}

pub fn decode_request(
    body: &[u8],
    encoding: OtlpEncoding,
) -> Result<ExportMetricsServiceRequest, String> {
    match encoding {
        OtlpEncoding::Protobuf => {
            ExportMetricsServiceRequest::decode(body).map_err(|e| format!("invalid protobuf: {e}"))
        }
        OtlpEncoding::Json => {
            serde_json::from_slice(body).map_err(|e| format!("invalid OTLP JSON: {e}"))
        }
    }
}

/// Encode the export response in the request's encoding.
pub fn encode_response(
    rejected: usize,
    message: Option<String>,
    encoding: OtlpEncoding,
) -> Vec<u8> {
    let resp = ExportMetricsServiceResponse {
        partial_success: (rejected > 0).then(|| ExportMetricsPartialSuccess {
            rejected_data_points: rejected as i64,
            error_message: message.unwrap_or_default(),
        }),
    };
    match encoding {
        OtlpEncoding::Protobuf => resp.encode_to_vec(),
        OtlpEncoding::Json => serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec()),
    }
}

// ---- Conversion ----

/// Points produced from one export request, plus what was dropped.
#[derive(Debug, Default)]
pub struct Converted {
    pub points: Vec<MetricPoint>,
    /// OTLP data points that produced nothing (invalid name or value).
    pub rejected: usize,
    /// The first rejection reason, for the partial-success message.
    pub first_error: Option<String>,
}

impl Converted {
    fn reject(&mut self, why: String) {
        self.rejected += 1;
        if self.first_error.is_none() {
            self.first_error = Some(why);
        }
    }
}

fn any_to_string(v: &AnyValue) -> Option<String> {
    if let Some(s) = &v.string_value {
        return Some(s.clone());
    }
    if let Some(b) = v.bool_value {
        return Some(b.to_string());
    }
    if let Some(i) = v.int_value {
        return Some(i.to_string());
    }
    if let Some(d) = v.double_value {
        return Some(d.to_string());
    }
    if let Some(a) = &v.array_value {
        let items: Vec<String> = a.values.iter().filter_map(any_to_string).collect();
        return serde_json::to_string(&items).ok();
    }
    if let Some(kv) = &v.kvlist_value {
        let map: BTreeMap<String, String> = kv
            .values
            .iter()
            .filter_map(|p| Some((p.key.clone(), any_to_string(p.value.as_ref()?)?)))
            .collect();
        return serde_json::to_string(&map).ok();
    }
    None
}

/// Cut to at most `MAX_TAG_LEN` bytes on a char boundary.
fn clip(mut s: String) -> String {
    if s.len() > MAX_TAG_LEN {
        let mut end = MAX_TAG_LEN;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

fn put_attrs(tags: &mut BTreeMap<String, String>, attrs: &[KeyValue]) {
    for kv in attrs {
        if kv.key.is_empty() || kv.key.len() > MAX_TAG_LEN {
            continue;
        }
        if tags.len() >= MAX_TAGS_PER_POINT && !tags.contains_key(&kv.key) {
            continue;
        }
        if let Some(v) = kv.value.as_ref().and_then(any_to_string) {
            tags.insert(kv.key.clone(), clip(v));
        }
    }
}

fn to_time(nanos: u64, now: DateTime<Utc>) -> DateTime<Utc> {
    if nanos == 0 {
        return now;
    }
    DateTime::from_timestamp_nanos(i64::try_from(nanos).unwrap_or(i64::MAX))
}

struct Ctx<'a> {
    source_id: Ulid,
    now: DateTime<Utc>,
    resource_tags: &'a BTreeMap<String, String>,
    out: &'a mut Converted,
}

impl Ctx<'_> {
    fn tags(&self, attrs: &[KeyValue]) -> BTreeMap<String, String> {
        // Data point attributes first so they win the tag budget and clashes.
        let mut tags = BTreeMap::new();
        put_attrs(&mut tags, attrs);
        for (k, v) in self.resource_tags {
            if tags.len() >= MAX_TAGS_PER_POINT {
                break;
            }
            tags.entry(k.clone()).or_insert_with(|| v.clone());
        }
        tags
    }

    /// Validate and push points that came from one OTLP data point.
    fn emit(&mut self, points: Vec<MetricPoint>) {
        let mut valid = Vec::with_capacity(points.len());
        for p in points {
            match p.validate() {
                Ok(()) => valid.push(p),
                Err(e) => {
                    self.out.reject(format!("{}: {e}", p.name));
                    return;
                }
            }
        }
        self.out.points.extend(valid);
    }

    fn point(
        &self,
        name: String,
        nanos: u64,
        value: f64,
        tags: BTreeMap<String, String>,
    ) -> MetricPoint {
        MetricPoint {
            source_id: self.source_id,
            name,
            timestamp: to_time(nanos, self.now),
            value,
            tags,
        }
    }

    fn numbers(&mut self, name: &str, dps: &[NumberDataPoint]) {
        for dp in dps {
            if dp.flags & FLAG_NO_RECORDED_VALUE != 0 {
                continue;
            }
            let value = match (dp.as_double, dp.as_int) {
                (Some(d), _) => d,
                (None, Some(i)) => i as f64,
                (None, None) => {
                    self.out.reject(format!("{name}: data point has no value"));
                    continue;
                }
            };
            let p = self.point(
                name.to_string(),
                dp.time_unix_nano,
                value,
                self.tags(&dp.attributes),
            );
            self.emit(vec![p]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn distribution(
        &mut self,
        name: &str,
        attrs: &[KeyValue],
        nanos: u64,
        count: u64,
        sum: Option<f64>,
        min: Option<f64>,
        max: Option<f64>,
    ) {
        let tags = self.tags(attrs);
        let mut pts = vec![self.point(format!("{name}.count"), nanos, count as f64, tags.clone())];
        for (suffix, v) in [("sum", sum), ("min", min), ("max", max)] {
            if let Some(v) = v {
                pts.push(self.point(format!("{name}.{suffix}"), nanos, v, tags.clone()));
            }
        }
        self.emit(pts);
    }
}

/// Flatten an export request into metric points for `source_id`.
pub fn convert(
    req: &ExportMetricsServiceRequest,
    source_id: Ulid,
    now: DateTime<Utc>,
) -> Converted {
    let mut out = Converted::default();
    for rm in &req.resource_metrics {
        let mut resource_tags = BTreeMap::new();
        if let Some(res) = &rm.resource {
            let picked: Vec<KeyValue> = res
                .attributes
                .iter()
                .filter(|kv| RESOURCE_TAGS.contains(&kv.key.as_str()))
                .cloned()
                .collect();
            put_attrs(&mut resource_tags, &picked);
        }
        let mut ctx = Ctx {
            source_id,
            now,
            resource_tags: &resource_tags,
            out: &mut out,
        };
        for sm in &rm.scope_metrics {
            for m in &sm.metrics {
                let name = m.name.as_str();
                if let Some(g) = &m.gauge {
                    ctx.numbers(name, &g.data_points);
                } else if let Some(s) = &m.sum {
                    ctx.numbers(name, &s.data_points);
                } else if let Some(h) = &m.histogram {
                    for dp in &h.data_points {
                        if dp.flags & FLAG_NO_RECORDED_VALUE == 0 {
                            ctx.distribution(
                                name,
                                &dp.attributes,
                                dp.time_unix_nano,
                                dp.count,
                                dp.sum,
                                dp.min,
                                dp.max,
                            );
                        }
                    }
                } else if let Some(h) = &m.exponential_histogram {
                    for dp in &h.data_points {
                        if dp.flags & FLAG_NO_RECORDED_VALUE == 0 {
                            ctx.distribution(
                                name,
                                &dp.attributes,
                                dp.time_unix_nano,
                                dp.count,
                                dp.sum,
                                dp.min,
                                dp.max,
                            );
                        }
                    }
                } else if let Some(s) = &m.summary {
                    for dp in &s.data_points {
                        if dp.flags & FLAG_NO_RECORDED_VALUE != 0 {
                            continue;
                        }
                        let tags = ctx.tags(&dp.attributes);
                        let nanos = dp.time_unix_nano;
                        let mut pts = vec![
                            ctx.point(
                                format!("{name}.count"),
                                nanos,
                                dp.count as f64,
                                tags.clone(),
                            ),
                            ctx.point(format!("{name}.sum"), nanos, dp.sum, tags.clone()),
                        ];
                        for q in &dp.quantile_values {
                            let mut t = tags.clone();
                            if t.len() < MAX_TAGS_PER_POINT || t.contains_key("quantile") {
                                t.insert("quantile".into(), q.quantile.to_string());
                            }
                            pts.push(ctx.point(name.to_string(), nanos, q.value, t));
                        }
                        ctx.emit(pts);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(k: &str, v: &str) -> KeyValue {
        KeyValue {
            key: k.into(),
            value: Some(AnyValue {
                string_value: Some(v.into()),
                ..Default::default()
            }),
        }
    }

    const T: u64 = 1_796_112_000_000_000_000; // 2026-12-01T08:00:00Z

    fn sample() -> ExportMetricsServiceRequest {
        ExportMetricsServiceRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(Resource {
                    attributes: vec![kv("service.name", "api"), kv("process.pid", "42")],
                }),
                scope_metrics: vec![ScopeMetrics {
                    metrics: vec![
                        Metric {
                            name: "queue.depth".into(),
                            gauge: Some(Gauge {
                                data_points: vec![NumberDataPoint {
                                    attributes: vec![kv("queue", "jobs")],
                                    time_unix_nano: T,
                                    as_int: Some(7),
                                    ..Default::default()
                                }],
                            }),
                            ..Default::default()
                        },
                        Metric {
                            name: "http.server.duration".into(),
                            histogram: Some(Histogram {
                                data_points: vec![HistogramDataPoint {
                                    time_unix_nano: T,
                                    count: 4,
                                    sum: Some(2.5),
                                    max: Some(1.25),
                                    ..Default::default()
                                }],
                            }),
                            ..Default::default()
                        },
                        Metric {
                            name: "bad name!".into(),
                            sum: Some(Sum {
                                data_points: vec![NumberDataPoint {
                                    time_unix_nano: T,
                                    as_double: Some(1.0),
                                    ..Default::default()
                                }],
                            }),
                            ..Default::default()
                        },
                    ],
                }],
            }],
        }
    }

    #[test]
    fn protobuf_round_trip_and_conversion() {
        let bytes = sample().encode_to_vec();
        let req = decode_request(&bytes, OtlpEncoding::Protobuf).unwrap();
        assert_eq!(req, sample());
        let source = Ulid::new();
        let out = convert(&req, source, Utc::now());
        let names: Vec<_> = out.points.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "queue.depth",
                "http.server.duration.count",
                "http.server.duration.sum",
                "http.server.duration.max"
            ]
        );
        let q = &out.points[0];
        assert_eq!(q.value, 7.0);
        assert_eq!(q.timestamp.to_rfc3339(), "2026-12-01T08:00:00+00:00");
        assert_eq!(q.tags.get("queue").map(String::as_str), Some("jobs"));
        assert_eq!(q.tags.get("service.name").map(String::as_str), Some("api"));
        assert!(!q.tags.contains_key("process.pid"));
        assert_eq!(out.rejected, 1);
        assert!(out.first_error.unwrap().contains("bad name!"));
    }

    #[test]
    fn json_with_string_ints_and_summary() {
        let body = serde_json::json!({
            "resourceMetrics": [{
                "resource": { "attributes": [
                    { "key": "host.name", "value": { "stringValue": "web-1" } }
                ]},
                "scopeMetrics": [{
                    "scope": { "name": "x" },
                    "metrics": [
                        { "name": "requests", "unit": "1", "sum": {
                            "aggregationTemporality": 2, "isMonotonic": true,
                            "dataPoints": [{
                                "attributes": [{ "key": "code", "value": { "intValue": "200" } }],
                                "startTimeUnixNano": "1796111940000000000",
                                "timeUnixNano": "1796112000000000000",
                                "asInt": "12"
                            }]
                        }},
                        { "name": "latency", "summary": { "dataPoints": [{
                            "timeUnixNano": 1796112000000000000u64,
                            "count": "3", "sum": 0.9,
                            "quantileValues": [{ "quantile": 0.5, "value": 0.2 }, { "quantile": 0.99, "value": 0.5 }]
                        }]}},
                        { "name": "stale", "gauge": { "dataPoints": [{ "flags": 1, "asDouble": 1.0 }] } }
                    ]
                }]
            }]
        });
        let req = decode_request(body.to_string().as_bytes(), OtlpEncoding::Json).unwrap();
        let out = convert(&req, Ulid::new(), Utc::now());
        assert_eq!(out.rejected, 0);
        let got: Vec<(String, f64, Option<String>)> = out
            .points
            .iter()
            .map(|p| (p.name.clone(), p.value, p.tags.get("quantile").cloned()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("requests".into(), 12.0, None),
                ("latency.count".into(), 3.0, None),
                ("latency.sum".into(), 0.9, None),
                ("latency".into(), 0.2, Some("0.5".into())),
                ("latency".into(), 0.5, Some("0.99".into())),
            ]
        );
        assert_eq!(out.points[0].tags["code"], "200");
        assert_eq!(out.points[0].tags["host.name"], "web-1");
    }

    #[test]
    fn response_encoding() {
        assert!(encode_response(0, None, OtlpEncoding::Protobuf).is_empty());
        assert_eq!(encode_response(0, None, OtlpEncoding::Json), b"{}");
        let pb = encode_response(2, Some("nope".into()), OtlpEncoding::Protobuf);
        let back = ExportMetricsServiceResponse::decode(pb.as_slice()).unwrap();
        assert_eq!(back.partial_success.unwrap().rejected_data_points, 2);
        let json: serde_json::Value =
            serde_json::from_slice(&encode_response(2, Some("nope".into()), OtlpEncoding::Json))
                .unwrap();
        assert_eq!(json["partialSuccess"]["rejectedDataPoints"], 2);
    }

    #[test]
    fn content_types() {
        assert_eq!(
            OtlpEncoding::from_content_type("application/x-protobuf"),
            Some(OtlpEncoding::Protobuf)
        );
        assert_eq!(
            OtlpEncoding::from_content_type("application/json; charset=utf-8"),
            Some(OtlpEncoding::Json)
        );
        assert_eq!(OtlpEncoding::from_content_type("text/plain"), None);
    }
}
