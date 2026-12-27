//! `wiki-db` — the only writer of wiki pages (D4, ADR-1633).
//!
//! It holds no business rules. Its job is the boundary: one call is one
//! transaction (D5), and the logic service `wiki` reaches this store only over
//! gRPC — never by opening a connection of its own.
//!
//! It runs on PostgreSQL 17 or later and on nothing else (ADR-1638). W2 of
//! `plans/the-wiki-module.md` builds boot, TLS and the schema; every
//! `WikiDbService` RPC answers `UNIMPLEMENTED`. W3 serves create and the three
//! reads; W4 serves update, delete, history and `LookupWrite`.

#![forbid(unsafe_code)]

pub mod boot;
pub mod rotate;
pub mod schema;
pub mod service;

/// Generated from the vendored contract (D16, D70).
///
/// The module tree MIRRORS the protobuf package path, and has to: generated
/// cross-package references are emitted as `super::super::common::v1::Meta`, so
/// a flattened tree fails to compile with an error that points at generated code
/// rather than at this file.
pub mod pb {
    pub mod yadgar {
        pub mod common {
            pub mod v1 {
                tonic::include_proto!("yadgar.common.v1");
            }
        }
        /// For `TagIdSet` alone (`ListWikiPagesRequest.require_tags`): wiki-db
        /// makes no tag call.
        pub mod tag {
            pub mod v1 {
                tonic::include_proto!("yadgar.tag.v1");
            }
        }
        pub mod wiki {
            pub mod v1 {
                tonic::include_proto!("yadgar.wiki.v1");
            }
        }
    }
}
