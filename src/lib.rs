//! `skeleton-db` — the only writer of the skeleton store (D4).
//!
//! It holds no business rules. Its job is the boundary: one call is one
//! transaction (D5), identity and scope are enforced here, and the logic service
//! reaches this store only over gRPC — never by opening a connection of its own.

#![forbid(unsafe_code)]

pub mod boot;
pub mod rotate;
pub mod schema;
pub mod service;
