//! `wiki-db` — the only writer of wiki pages (D4, ADR-1633).
//!
//! It holds no business rules. Its job is the boundary: one call is one
//! transaction (D5), and the logic service `wiki` reaches this store only over
//! gRPC — never by opening a connection of its own.
//!
//! It runs on PostgreSQL 17 or later and on nothing else (ADR-1638). W2 of
//! `plans/the-wiki-module.md` built boot, TLS and the schema; W3 serves
//! `CreateWikiPage` and the three reads (`GetWikiPage`, `BatchGetWikiPages`,
//! `ListWikiPages`); W4 serves update, delete, the two history reads and
//! `LookupWrite`; W9 keeps a chunk row set per page and serves search and
//! section reads; the WO10 (f2) forget marker is listed and recorded for
//! `wiki`'s forget loop (`forget`); W11 sweeps expired claims and erases
//! expired tombstones (`sweep`).

#![forbid(unsafe_code)]

pub mod backfill;
pub mod boot;
pub mod bounds;
pub mod chunk;
pub mod forget;
pub mod history;
pub mod lookup;
pub mod project_arm;
pub mod read;
pub mod rotate;
pub mod rows;
pub mod schema;
pub mod search;
pub mod section;
pub mod service;
pub mod setting;
pub mod sql;
pub mod sweep;
pub mod txn;
pub mod write;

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
