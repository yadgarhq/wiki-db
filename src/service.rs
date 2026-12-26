//! The RPC surface of this `-db`, which the skeleton does not have yet.
//!
//! **ADD THE MODULE'S `-db` SERVICE HERE.** yadgarhq/skeleton-db's `src/service.rs`
//! is the pattern: one RPC is one transaction (D5), scope is enforced on every
//! path, and each handler starts a `yadgar_telemetry::observe::Call` named with
//! [`SERVICE`]. Add the generated server to the routes in `src/main.rs`.

/// The name this service reports in its metrics and in the rotation gauges.
pub const SERVICE: &str = "skeleton-db";
