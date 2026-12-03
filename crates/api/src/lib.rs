//! Stomatopod HTTP API: REST routes, auth middleware, digests, and OpenAPI.
//!
//! The console lives in `stomatopod-app`; `stomatopod-web` mounts it next to
//! this router, and the console calls [`router::api_routes`] in-process.

pub mod digest;
pub mod error;
pub mod extractors;
pub mod html;
pub mod middleware;
pub mod openapi;
pub mod router;
pub mod routes;
pub mod state;

pub use router::build_router;
pub use state::AppState;
