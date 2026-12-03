//! In-process calls to the JSON API (`/api/v1/...`).
//!
//! The API handlers hold the rules for alerts, funnels, notification
//! destinations, digests and the rest. Rather than copy them, console pages
//! send the handler a request in-process: no network, no serialization of
//! anything but the JSON body, and the same checks a script would hit.
//!
//! The request carries the [`Principal`] the auth middleware already
//! resolved for the console request, plus its cookies (the password change
//! needs the session), and any `Set-Cookie` the handler returns is passed on.

use std::{fmt, sync::Arc};

use axum::body::Body;
use http::{Method, Request, StatusCode, header};
use serde::{Serialize, de::DeserializeOwned};
use stomatopod_api::{middleware::auth::Principal, state::AppState};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{error::not_found, request, response::response_headers},
};
use tower::ServiceExt;

pub mod types;

/// The API router, built once per console router.
#[derive(Clone)]
pub struct Api(axum::Router);

impl Api {
    pub fn new(state: Arc<AppState>) -> Self {
        Self(stomatopod_api::router::api_routes().with_state(state))
    }
}

/// A response outside 2xx that the page did not expect.
#[derive(Debug)]
pub struct ApiFailure {
    pub status: StatusCode,
    pub message: String,
}

impl fmt::Display for ApiFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "API returned {}: {}", self.status, self.message)
    }
}

impl std::error::Error for ApiFailure {}

/// Largest response body a page reads (JSON only; CSV goes to the browser).
const BODY_LIMIT: usize = 16 * 1024 * 1024;

async fn call(
    cx: &Cx,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
) -> Result<(StatusCode, Vec<u8>)> {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(cookie) = request::headers(cx).get(header::COOKIE) {
        req = req.header(header::COOKIE, cookie.clone());
    }
    if body.is_some() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    let mut req = req.body(Body::from(body.unwrap_or_default()))?;
    if let Some(principal) = request::extensions(cx).get::<Principal>() {
        req.extensions_mut().insert(principal.clone());
    }
    let resp = context::<Api>(cx).0.clone().oneshot(req).await?;
    let status = resp.status();
    for cookie in resp.headers().get_all(header::SET_COOKIE) {
        response_headers(cx).append(header::SET_COOKIE, cookie.clone());
    }
    let bytes = axum::body::to_bytes(resp.into_body(), BODY_LIMIT).await?;
    Ok((status, bytes.to_vec()))
}

/// The `error` field of a JSON error body, or the body as text.
fn message(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_string())
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    // Handlers that return no body decode as `null` (e.g. into `()`).
    let body: &[u8] = if body.is_empty() { b"null" } else { body };
    Ok(serde_json::from_slice(body)?)
}

/// GET a resource. A 404 becomes the console's 404; any other failure is an
/// error page.
pub async fn get<T: DeserializeOwned>(cx: &Cx, path: &str) -> Result<T> {
    let (status, body) = call(cx, Method::GET, path, None).await?;
    if status == StatusCode::NOT_FOUND {
        return Err(not_found().into());
    }
    if !status.is_success() {
        return Err(ApiFailure {
            status,
            message: message(&body),
        }
        .into());
    }
    decode(&body)
}

/// Send a change. A rejected request (4xx) comes back as `Ok(Err(message))`
/// so the page can show the message beside the form; anything else that
/// fails is an error page.
pub async fn send<T: DeserializeOwned>(
    cx: &Cx,
    method: Method,
    path: &str,
    body: &impl Serialize,
) -> Result<std::result::Result<T, String>> {
    let (status, resp) = call(cx, method, path, Some(serde_json::to_vec(body)?)).await?;
    if status.is_client_error() {
        return Ok(Err(message(&resp)));
    }
    if !status.is_success() {
        return Err(ApiFailure {
            status,
            message: message(&resp),
        }
        .into());
    }
    Ok(Ok(decode(&resp)?))
}

/// [`send`] for a request without a body, such as DELETE.
pub async fn send_empty<T: DeserializeOwned>(
    cx: &Cx,
    method: Method,
    path: &str,
) -> Result<std::result::Result<T, String>> {
    let (status, resp) = call(cx, method, path, None).await?;
    if status.is_client_error() {
        return Ok(Err(message(&resp)));
    }
    if !status.is_success() {
        return Err(ApiFailure {
            status,
            message: message(&resp),
        }
        .into());
    }
    Ok(Ok(decode(&resp)?))
}
