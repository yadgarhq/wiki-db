//! A stored row, as the two read shapes the service answers with. Ported from
//! memory-db's `src/rows.rs`.
//!
//! **TIMESTAMPS TRAVEL AS MICROSECONDS SINCE THE EPOCH.** PostgreSQL stores
//! `TIMESTAMPTZ` at microsecond precision, and reading it as an exact
//! `BIGINT` (`EXTRACT` returns `numeric`) needs no date-time crate in this
//! tree. The conversion to `google.protobuf.Timestamp` is [`timestamp`].

use prost_types::Timestamp;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::Row as _;
use tonic::Status;

use crate::pb::yadgar::common::v1::Meta;
use crate::pb::yadgar::wiki::v1::{WikiPage, WikiPageSummary};
use crate::sql::internal;

/// `col` as microseconds since the epoch, named `alias`.
macro_rules! micros {
    ($col:literal, $alias:literal) => {
        concat!(
            "(EXTRACT(EPOCH FROM ",
            $col,
            ") * 1000000)::BIGINT AS ",
            $alias
        )
    };
}

/// Every column [`page`] reads.
pub const COLUMNS: &str = concat!(
    "id, version, project_id, owner_user_id, team_id, visibility, created_by, updated_by, ",
    micros!("created_at", "created_us"),
    ", ",
    micros!("updated_at", "updated_us"),
    ", name, title, content, category, tags, links",
);

/// Every column [`summary`] reads: never `content` (D48). `content_bytes` is
/// the stored column, never `octet_length(content)`, which would de-TOAST
/// every body a list touches.
pub const SUMMARY_COLUMNS: &str = concat!(
    "id, version, name, title, category, tags, visibility, content_bytes, ",
    micros!("updated_at", "updated_us"),
);

/// Microseconds since the epoch as a protobuf timestamp.
pub fn timestamp(micros: i64) -> Timestamp {
    Timestamp {
        seconds: micros.div_euclid(1_000_000),
        nanos: (micros.rem_euclid(1_000_000) * 1_000) as i32,
    }
}

pub fn page(row: &PgRow) -> Result<WikiPage, Status> {
    let tags: Json<Vec<String>> = row.try_get("tags").map_err(internal)?;
    let links: Json<Vec<String>> = row.try_get("links").map_err(internal)?;
    Ok(WikiPage {
        meta: Some(Meta {
            id: row.try_get("id").map_err(internal)?,
            version: version(row)?,
            project_id: row.try_get("project_id").map_err(internal)?,
            owner_user_id: row.try_get("owner_user_id").map_err(internal)?,
            team_id: row.try_get("team_id").map_err(internal)?,
            // Returned as stored, an unknown number included: proto3 enums are
            // open. The read predicate already treated it as PRIVATE.
            visibility: visibility(row)?,
            created_by: row.try_get("created_by").map_err(internal)?,
            updated_by: row.try_get("updated_by").map_err(internal)?,
            created_at: Some(timestamp(row.try_get("created_us").map_err(internal)?)),
            updated_at: Some(timestamp(row.try_get("updated_us").map_err(internal)?)),
            // Every read filters `deleted_at IS NULL`, so a returned row is live.
            deleted_at: None,
            derived_from: Vec::new(),
        }),
        name: row.try_get("name").map_err(internal)?,
        title: row.try_get("title").map_err(internal)?,
        content: row.try_get("content").map_err(internal)?,
        category: row.try_get("category").map_err(internal)?,
        tags: tags.0,
        links: links.0,
    })
}

pub fn summary(row: &PgRow) -> Result<WikiPageSummary, Status> {
    let tags: Json<Vec<String>> = row.try_get("tags").map_err(internal)?;
    let bytes: i32 = row.try_get("content_bytes").map_err(internal)?;
    Ok(WikiPageSummary {
        id: row.try_get("id").map_err(internal)?,
        version: version(row)?,
        name: row.try_get("name").map_err(internal)?,
        title: row.try_get("title").map_err(internal)?,
        category: row.try_get("category").map_err(internal)?,
        tags: tags.0,
        visibility: visibility(row)?,
        updated_at: Some(timestamp(row.try_get("updated_us").map_err(internal)?)),
        // The column's CHECK holds it at 0 or more.
        content_bytes: u64::try_from(bytes).map_err(|_| Status::internal("storage error"))?,
    })
}

fn visibility(row: &PgRow) -> Result<i32, Status> {
    Ok(i32::from(
        row.try_get::<i16, _>("visibility").map_err(internal)?,
    ))
}

fn version(row: &PgRow) -> Result<u64, Status> {
    let v: i64 = row.try_get("version").map_err(internal)?;
    // The column's CHECK holds it at 1 or more.
    u64::try_from(v).map_err(|_| Status::internal("storage error"))
}

#[cfg(test)]
mod tests {
    use super::timestamp;

    #[test]
    fn microseconds_become_seconds_and_nanos() {
        let t = timestamp(1_700_000_000_123_456);
        assert_eq!((t.seconds, t.nanos), (1_700_000_000, 123_456_000));
    }

    #[test]
    fn a_time_before_the_epoch_keeps_nanos_non_negative() {
        let t = timestamp(-1);
        assert_eq!((t.seconds, t.nanos), (-1, 999_999_000));
    }
}
