//! Shared Stomatopod design system: pure presentational Dioxus components and
//! brand CSS tokens.
//!
//! Used by the marketing site (`stomatopod-www`). The dashboard is the
//! Topcoat console in `stomatopod-app` and does not use these components.

pub mod button;
pub mod card;
pub mod skeleton;
pub mod stat;

pub use button::{Button, ButtonVariant};
pub use card::{Card, EmptyState, SectionHeader};
pub use skeleton::Skeleton;
pub use stat::{DeltaDir, DeltaInfo, StatTile};
