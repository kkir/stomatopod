//! Stomatopod's server process: CLI, config, storage bootstrap, background
//! workers, and the HTTP wiring that mounts the console (`stomatopod-app`)
//! on the REST/ingest/auth router (`stomatopod-api`). Alert evaluation lives
//! in `stomatopod-alerts`.

pub use stomatopod_alerts as alerts;
pub use stomatopod_api::{digest, error, extractors, middleware, openapi, router, routes, state};
pub mod server;
