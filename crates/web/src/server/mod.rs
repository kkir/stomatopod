//! Native server entry point: CLI, config, storage bootstrap, and the wiring
//! that mounts the console on the REST router ([`launch`]). Login HTML lives
//! in `stomatopod-api`.

mod launch;

pub use launch::{app, bootstrap_self_hosted, run};
pub use stomatopod_api::html;
