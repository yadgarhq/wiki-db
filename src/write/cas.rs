//! `UpdateWikiPage` and `DeleteWikiPage`: owner-only compare-and-set writes.
//! Ported from memory-db's `src/write/cas.rs`, with task-db's caller
//! fingerprint (ADR-1051) and wiki's version row (ADR-1668).
//!
//! **THE WRITE REACH IS THE OWNER, WHATEVER THE VISIBILITY.** A PROJECT, TEAM
//! or ORG page is readable by others (the read predicate in `sql.rs`), and
//! writable by its owner alone (plan, Behaviour: "PROJECT is a read arm only.
//! The write reach stays the owner"). So no write builds on `Reach` or
//! `Readable`: each carries arms that reach non-owners. The predicate here is
//! its own, and short:
//!
//! ```text
//! id = $id AND version = $v AND owner_user_id = $user
//!   AND project_id = $scope.project_id AND <LIVE>
//! ```
//!
//! The project axis is `scope.project_id` by EQUALITY, never the read set
//! (`Scope.project_ids`): the read set names projects a caller may read, not
//! the one it writes in.
//!
//! **THE LOCK ORDER (plan, "Transactions and lock order"; the PostgreSQL form
//! of ADR-1852).** After `SET LOCAL lock_timeout`, the statements are:
//!
//! 1. the D9 claim (`idem::pg::claim`), an `INSERT ... ON CONFLICT DO
//!    NOTHING` with no read before it;
//! 2. the CAS `UPDATE`, which takes the only row lock on the page. No plain
//!    read of the page precedes it: at READ COMMITTED the `UPDATE` waits for
//!    a competing writer, then re-checks its `WHERE` against the row that
//!    writer committed, so exactly one of N racers at one version matches;
//! 3. for an update, the version row, `INSERT ... SELECT` from the page row
//!    this transaction now holds locked (`super::insert_version`, W3's own).
//!    No `MAX(version)` read exists;
//! 4. for an update, from W9, the new version's chunk rows replace the old
//!    ones (`super::replace_chunks`), under the same lock.
//!
//! `tests/concurrency.rs` forces both interleavings that a read before step 2
//! would get wrong.
//!
//! **A DELETE WRITES NO VERSION ROW AND DOES NOT MOVE THE VERSION** (plan,
//! Behaviour "Delete"). The page row keeps the version of its last version
//! row, so Schema 2's rule (the current version's row equals the page row)
//! holds for a tombstone too. memory-db moves the version on delete; wiki-db
//! has a history the version indexes, and the tombstone filter already keeps
//! every later CAS off the row.
//!
//! **ONE REFUSAL TEXT** ([`WRITE_REFUSED`]) for a version mismatch, a missing
//! or deleted row, and a row out of write reach, on both RPCs.
//!
//! **CONTENTION** (ADR-1616) is `crate::sql::retrying`: a deadlock (`40P01`)
//! retries the whole transaction, a lock timeout (`55P03`) answers
//! `UNAVAILABLE` at once. `yadgar_store::sqlstate` classifies.

use std::time::Duration;

use prost::Message as _;
use sqlx::types::Json;
use sqlx::{Postgres, Row as _, Transaction};
use tonic::Status;
use yadgar_dial::Deadline;
use yadgar_store::idem::{self, Claim, ClaimTable, Claimed};

use super::mask::{self, Field};
use super::{
    claim_failure, idem_failure, insert_version, payload, replace_chunks, validate, CLAIMS,
    DELETE_WIKI_PAGE, UPDATE_WIKI_PAGE,
};
use crate::pb::yadgar::common::v1::{Meta, Scope};
use crate::pb::yadgar::wiki::v1::*;
use crate::rows::timestamp;
use crate::service::WikiDb;
use crate::sql::{engine, internal, no_nul, retrying, scope_of, Builder, Failure, LIVE};
use crate::txn;

/// What `UpdateWikiPage` and `DeleteWikiPage` answer when the compare-and-set
/// matches no row, whatever the reason. task-db's `UPDATE_REFUSED`, with the
/// noun changed. The advice is conditional on what a re-read shows, because a
/// non-owner who can READ the page gets the same version back.
pub const WRITE_REFUSED: &str = "version mismatch, no such wiki page in this scope, or a page \
     this caller may not edit. Re-read: if the version has moved, retry with the new one. If \
     the read returns the same version, or returns nothing, retrying will fail identically.";

fn refused() -> Failure {
    Failure::Status(Status::failed_precondition(WRITE_REFUSED))
}

/// What both writes check and claim before a connection is taken.
struct Cas<'a> {
    scope: &'a Scope,
    id: &'a str,
    /// `None` when `expect_version` passes `BIGINT`: no row is at it.
    version: Option<i64>,
    claim: Claim<'a>,
    payload: Vec<u8>,
}

/// The request fields [`Cas::new`] takes, named.
struct Asked<'a> {
    scope: &'a Scope,
    id: &'a str,
    expect_version: u64,
    key: &'a str,
    caller: Option<&'a [u8; 32]>,
}

impl<'a> Cas<'a> {
    fn new(asked: Asked<'a>, rpc: &'static str, payload: Vec<u8>) -> Self {
        Cas {
            scope: asked.scope,
            id: asked.id,
            version: i64::try_from(asked.expect_version).ok(),
            claim: Claim {
                project_id: &asked.scope.project_id,
                user_id: &asked.scope.user_id,
                key: asked.key,
                rpc,
                caller: asked.caller,
            },
            payload,
        }
    }

    /// `WHERE` and the owner-only predicate the module docs state.
    fn push_where(&self, query: &mut Builder, version: i64) {
        query.push(" WHERE id = ");
        query.push_bind(self.id.to_string());
        query.push(" AND version = ");
        query.push_bind(version);
        query.push(" AND owner_user_id = ");
        query.push_bind(self.scope.user_id.clone());
        query.push(" AND project_id = ");
        query.push_bind(self.scope.project_id.clone());
        query.push(" AND ");
        query.push(LIVE);
    }

    /// Take the claim. `Ok(Some(bytes))` is a replay of the stored answer.
    /// A replay's two lock waits end by `deadline` (`claim_within`, ADR-1919
    /// (3)); `ceiling` is [`txn::Held::ceiling`].
    async fn claim(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        deadline: Deadline,
        ceiling: Duration,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let table = ClaimTable::new(CLAIMS).map_err(idem_failure)?;
        match idem::pg::claim_within(tx, &table, &self.claim, &self.payload, || {
            deadline.bound(ceiling)
        })
        .await
        .map_err(claim_failure)?
        {
            Claimed::Fresh => Ok(None),
            Claimed::Replay(original) => Ok(Some(original)),
            Claimed::Differs => Err(Status::invalid_argument(idem::DIFFERENT_REQUEST).into()),
            Claimed::DifferentOperation => {
                Err(Status::invalid_argument(idem::DIFFERENT_OPERATION).into())
            }
        }
    }

    async fn record(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        response: &[u8],
    ) -> Result<(), Failure> {
        let table = ClaimTable::new(CLAIMS).map_err(idem_failure)?;
        idem::pg::record(tx, &table, &self.claim, response)
            .await
            .map_err(idem_failure)
    }
}

fn decode<T: prost::Message + Default>(original: &[u8]) -> Result<T, Failure> {
    T::decode(original).map_err(|e| {
        tracing::error!(error = %e, "wiki-db stored a claim it cannot decode");
        Failure::Status(Status::internal("storage error"))
    })
}

impl WikiDb {
    pub(crate) async fn update(
        &self,
        req: UpdateWikiPageRequest,
        deadline: Deadline,
    ) -> Result<UpdateWikiPageResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("id", &req.id)?;
        let key = validate::key(req.idempotency.as_ref())?;
        let caller = validate::caller_fingerprint(&req.caller_fingerprint)?;
        let page = req
            .page
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("page is required"))?;
        let fields = mask::of(req.update_mask.as_ref(), page)?;
        let payload = payload::update(&req.id, req.expect_version, &fields, page);
        let asked = Asked {
            scope,
            id: &req.id,
            expect_version: req.expect_version,
            key,
            caller: caller.as_ref(),
        };
        let cas = Cas::new(asked, UPDATE_WIKI_PAGE, payload);
        retrying(deadline, || self.update_once(&cas, page, &fields, deadline)).await
    }

    async fn update_once(
        &self,
        cas: &Cas<'_>,
        page: &WikiPage,
        fields: &[Field],
        deadline: Deadline,
    ) -> Result<UpdateWikiPageResponse, Failure> {
        let mut held = txn::acquire(&self.pool, deadline).await?;
        let ceiling = held.ceiling();
        let mut tx = held.begin_write(deadline).await?;
        // 1. THE CLAIM COMES FIRST, so a replay answers before the CAS below
        // runs against a version the first attempt already moved.
        if let Some(original) = cas.claim(&mut tx, deadline, ceiling).await? {
            tx.rollback().await.map_err(engine)?;
            return decode(&original);
        }
        let Some(version) = cas.version else {
            tx.rollback().await.map_err(engine)?;
            return Err(refused());
        };

        // 2. The CAS: the page's only row lock.
        // THE SECOND LOCK WAIT: re-armed from what is left (ADR-1919 (3)).
        // The statements after it wait on nothing another session holds: the
        // version row's key is this page's new version, under this page's
        // lock, and `record` updates the claim row this transaction took.
        txn::Held::relock(&mut tx, deadline, ceiling).await?;
        let mut query =
            Builder::new("UPDATE wiki_page SET version = version + 1, updated_at = now()");
        query.push(", updated_by = ");
        query.push_bind(cas.scope.user_id.clone());
        for field in fields {
            push_set(&mut query, *field, page)?;
        }
        cas.push_where(&mut query, version);
        query.push(
            " RETURNING id, version, project_id, owner_user_id, team_id, visibility, \
             created_by, updated_by, title, content, \
             (EXTRACT(EPOCH FROM created_at) * 1000000)::BIGINT AS created_us, \
             (EXTRACT(EPOCH FROM updated_at) * 1000000)::BIGINT AS updated_us",
        );
        let Some(row) = query
            .build()
            .fetch_optional(&mut *tx)
            .await
            .map_err(engine)?
        else {
            tx.rollback().await.map_err(engine)?;
            return Err(refused());
        };

        // 3. The version row of the new version, from the row as locked.
        insert_version(&mut tx, cas.id).await?;
        // 4. The new version's chunk rows replace the old ones, under the
        // same row lock (W9). EVERY update does it, not only a content or
        // title edit: the version moved, and a search keeps only chunk rows
        // at their page's version.
        let get = |e: sqlx::Error| Failure::Status(internal(e));
        let version: i64 = row.try_get("version").map_err(get)?;
        let title: String = row.try_get("title").map_err(get)?;
        let content: String = row.try_get("content").map_err(get)?;
        replace_chunks(&mut tx, cas.id, version, &title, &content)
            .await
            .map_err(engine)?;
        let response = UpdateWikiPageResponse {
            meta: Some(meta(&row)?),
        };
        cas.record(&mut tx, &response.encode_to_vec()).await?;
        tx.commit().await.map_err(engine)?;
        Ok(response)
    }

    pub(crate) async fn delete(
        &self,
        req: DeleteWikiPageRequest,
        deadline: Deadline,
    ) -> Result<DeleteWikiPageResponse, Status> {
        let scope = scope_of(&req.scope)?;
        no_nul("id", &req.id)?;
        let key = validate::key(req.idempotency.as_ref())?;
        let caller = validate::caller_fingerprint(&req.caller_fingerprint)?;
        let payload = payload::delete(&req.id, req.expect_version);
        let asked = Asked {
            scope,
            id: &req.id,
            expect_version: req.expect_version,
            key,
            caller: caller.as_ref(),
        };
        let cas = Cas::new(asked, DELETE_WIKI_PAGE, payload);
        retrying(deadline, || self.delete_once(&cas, deadline)).await
    }

    /// Soft (D26): the tombstone is `deleted_at`. The erase is W11's sweep.
    async fn delete_once(
        &self,
        cas: &Cas<'_>,
        deadline: Deadline,
    ) -> Result<DeleteWikiPageResponse, Failure> {
        let mut held = txn::acquire(&self.pool, deadline).await?;
        let ceiling = held.ceiling();
        let mut tx = held.begin_write(deadline).await?;
        if let Some(original) = cas.claim(&mut tx, deadline, ceiling).await? {
            tx.rollback().await.map_err(engine)?;
            return decode(&original);
        }
        let Some(version) = cas.version else {
            tx.rollback().await.map_err(engine)?;
            return Err(refused());
        };

        // THE SECOND LOCK WAIT, as in `update_once`.
        txn::Held::relock(&mut tx, deadline, ceiling).await?;
        // THE FORGET MARKER (WO10 (f2)) goes NULL in the SAME statement as
        // the tombstone, so no committed delete has a stale marker: `wiki`'s
        // forget loop lists it until graph has been told (`crate::forget`).
        let mut query =
            Builder::new("UPDATE wiki_page SET deleted_at = now(), forget_enqueued_at = NULL");
        cas.push_where(&mut query, version);
        let done = query.build().execute(&mut *tx).await.map_err(engine)?;
        if done.rows_affected() == 0 {
            tx.rollback().await.map_err(engine)?;
            return Err(refused());
        }

        let response = DeleteWikiPageResponse {};
        cas.record(&mut tx, &response.encode_to_vec()).await?;
        tx.commit().await.map_err(engine)?;
        Ok(response)
    }
}

/// `, <column> = <value>` for one masked field, and `content_bytes` with
/// `content` (D48: summaries read the column, never `octet_length`).
fn push_set(query: &mut Builder, field: Field, page: &WikiPage) -> Result<(), Failure> {
    query.push(format!(", {} = ", field.path()));
    match field {
        Field::Category => query.push_bind(page.category.clone()),
        Field::Content => {
            query.push_bind(page.content.clone());
            // `bounds::content` holds it at 1,048,576 or less.
            let bytes = i32::try_from(page.content.len())
                .map_err(|_| Status::invalid_argument("page.content is too long"))?;
            query.push(", content_bytes = ");
            query.push_bind(bytes)
        }
        Field::Links => query.push_bind(Json(page.links.clone())),
        Field::Name => query.push_bind(page.name.clone()),
        Field::Tags => query.push_bind(Json(page.tags.clone())),
        Field::Title => query.push_bind(page.title.clone()),
    };
    Ok(())
}

/// The updated row's `Meta`, from the `RETURNING` list.
fn meta(row: &sqlx::postgres::PgRow) -> Result<Meta, Failure> {
    let get = |e: sqlx::Error| Failure::Status(internal(e));
    let version: i64 = row.try_get("version").map_err(get)?;
    Ok(Meta {
        id: row.try_get("id").map_err(get)?,
        version: u64::try_from(version)
            .map_err(|_| Failure::Status(Status::internal("storage error")))?,
        project_id: row.try_get("project_id").map_err(get)?,
        owner_user_id: row.try_get("owner_user_id").map_err(get)?,
        team_id: row.try_get("team_id").map_err(get)?,
        visibility: i32::from(row.try_get::<i16, _>("visibility").map_err(get)?),
        created_by: row.try_get("created_by").map_err(get)?,
        updated_by: row.try_get("updated_by").map_err(get)?,
        created_at: Some(timestamp(row.try_get("created_us").map_err(get)?)),
        updated_at: Some(timestamp(row.try_get("updated_us").map_err(get)?)),
        deleted_at: None,
        derived_from: Vec::new(),
    })
}
