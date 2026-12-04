//! OTLP over gRPC: the `MetricsService/Export` unary call, served on the
//! main port next to OTLP/HTTP.
//!
//! gRPC is HTTP/2 POST with a 5-byte frame header per message (a compressed
//! flag and a big-endian length) and the status in trailers. That is small
//! enough to speak directly with axum instead of pulling in a gRPC server:
//! the server accepts HTTP/2 without TLS ("h2c", prior knowledge), which is
//! what an exporter configured with `insecure: true` uses. Behind TLS the
//! reverse proxy must speak HTTP/2 (gRPC) to this port.

use std::{convert::Infallible, io::Read, sync::Arc};

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
};
use chrono::Utc;
use http_body::Frame;
use http_body_util::StreamBody;
use stomatopod_ingest::otlp::{self, OtlpEncoding};

use crate::{
    routes::data::{ingest_source, store_points, MAX_OTLP_POINTS},
    state::AppState,
};

/// Path an OTLP gRPC exporter calls.
pub const EXPORT_PATH: &str = "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export";

/// Largest accepted message, after decompression.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;

/// gRPC status codes used here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    Ok = 0,
    InvalidArgument = 3,
    ResourceExhausted = 8,
    Unimplemented = 12,
    Internal = 13,
    Unavailable = 14,
    Unauthenticated = 16,
}

/// A "trailers-only" error response: HTTP 200 with the status in headers.
fn status(code: Code, message: &str) -> Response {
    let mut resp = Response::new(Body::empty());
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/grpc"),
    );
    h.insert("grpc-status", HeaderValue::from(code as i32));
    if let Ok(v) = HeaderValue::from_str(&percent_encode(message)) {
        h.insert("grpc-message", v);
    }
    resp
}

/// gRPC percent-encodes `grpc-message` outside printable ASCII and `%`.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if (0x20..0x7f).contains(&b) && b != b'%' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Split the first length-prefixed message off `body` and decompress it.
pub fn unframe(body: &[u8], encoding: Option<&str>) -> Result<Vec<u8>, (Code, String)> {
    let bad = |m: &str| (Code::InvalidArgument, m.to_string());
    if body.len() < 5 {
        return Err(bad("missing gRPC message frame"));
    }
    let compressed = body[0];
    let len = u32::from_be_bytes([body[1], body[2], body[3], body[4]]) as usize;
    if len > MAX_MESSAGE {
        return Err((Code::ResourceExhausted, "message too large".into()));
    }
    let msg = body
        .get(5..5 + len)
        .ok_or_else(|| bad("truncated gRPC message"))?;
    match (compressed, encoding.unwrap_or("identity")) {
        (0, _) => Ok(msg.to_vec()),
        (1, "gzip") => {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(msg)
                .take(MAX_MESSAGE as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| bad(&format!("invalid gzip: {e}")))?;
            if out.len() > MAX_MESSAGE {
                return Err((Code::ResourceExhausted, "message too large".into()));
            }
            Ok(out)
        }
        (1, other) => Err((
            Code::Unimplemented,
            format!("grpc-encoding {other} is not supported; use gzip or none"),
        )),
        _ => Err(bad("invalid compressed flag")),
    }
}

/// Prefix `msg` with an uncompressed frame header.
pub fn frame(msg: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(msg.len() + 5);
    out.push(0);
    out.extend_from_slice(&(msg.len() as u32).to_be_bytes());
    out.extend_from_slice(msg);
    out.into()
}

/// POST `/opentelemetry.proto.collector.metrics.v1.MetricsService/Export`.
///
/// Authenticated like OTLP/HTTP: `authorization: Bearer <ingest key>` sent as
/// gRPC metadata (the exporter's `headers` setting).
pub async fn export(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !ct.starts_with("application/grpc") {
        let mut r = Response::new(Body::from("expected application/grpc"));
        *r.status_mut() = StatusCode::UNSUPPORTED_MEDIA_TYPE;
        return r;
    }
    if ct.starts_with("application/grpc+") && ct != "application/grpc+proto" {
        return status(Code::Unimplemented, "only protobuf messages are supported");
    }
    let source_id = match ingest_source(&state, &headers).await {
        Ok(id) => id,
        Err(_) => return status(Code::Unauthenticated, "a source ingest key is required"),
    };
    let encoding = headers.get("grpc-encoding").and_then(|v| v.to_str().ok());
    let msg = match unframe(&body, encoding) {
        Ok(m) => m,
        Err((code, m)) => return status(code, &m),
    };
    let req = match otlp::decode_request(&msg, OtlpEncoding::Protobuf) {
        Ok(r) => r,
        Err(e) => return status(Code::InvalidArgument, &e),
    };
    let converted = otlp::convert(&req, source_id, Utc::now());
    if converted.points.len() > MAX_OTLP_POINTS {
        return status(
            Code::ResourceExhausted,
            &format!("at most {MAX_OTLP_POINTS} points per export; lower the exporter batch size"),
        );
    }
    if let Err(resp) = store_points(&state, converted.points).await {
        let code = if resp.status() == StatusCode::SERVICE_UNAVAILABLE {
            Code::Unavailable
        } else {
            Code::Internal
        };
        return status(code, "storage unavailable");
    }
    let reply = otlp::encode_response(
        converted.rejected,
        converted.first_error,
        OtlpEncoding::Protobuf,
    );
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from(Code::Ok as i32));
    let frames = futures::stream::iter([
        Ok::<_, Infallible>(Frame::data(frame(&reply))),
        Ok(Frame::trailers(trailers)),
    ]);
    let mut resp = Response::new(Body::new(StreamBody::new(frames)));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/grpc"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn frames_round_trip() {
        let f = frame(b"hello");
        assert_eq!(&f[..5], &[0, 0, 0, 0, 5]);
        assert_eq!(unframe(&f, None).unwrap(), b"hello");
    }

    #[test]
    fn gzip_frames_decompress() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"metrics").unwrap();
        let z = gz.finish().unwrap();
        let mut body = vec![1];
        body.extend_from_slice(&(z.len() as u32).to_be_bytes());
        body.extend_from_slice(&z);
        assert_eq!(unframe(&body, Some("gzip")).unwrap(), b"metrics");
        assert_eq!(
            unframe(&body, Some("snappy")).unwrap_err().0,
            Code::Unimplemented
        );
    }

    #[test]
    fn rejects_short_and_oversized_frames() {
        assert_eq!(unframe(&[0, 0], None).unwrap_err().0, Code::InvalidArgument);
        assert_eq!(
            unframe(&[0, 0, 0, 0, 9, 1], None).unwrap_err().0,
            Code::InvalidArgument
        );
        assert_eq!(
            unframe(&[0, 0xff, 0xff, 0xff, 0xff], None).unwrap_err().0,
            Code::ResourceExhausted
        );
    }

    #[test]
    fn encodes_messages() {
        assert_eq!(percent_encode("bad 100%\n"), "bad 100%25%0A");
    }
}
