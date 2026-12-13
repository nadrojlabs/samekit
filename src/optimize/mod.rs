//! `samekit optimize`: subscription optimization by task. See `docs/specs/optimize.md`.
//! Reads the same session digests handoff builds; suggests, never changes anything.

pub mod autopilot;
pub mod classify;
pub mod learn;
pub mod models;
pub mod statusline;
pub mod suggest;
pub mod usage;
