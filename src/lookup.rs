//! `LookupWrite` (ADR-1051): a read of the D9 claim ledger by idempotency key,
//! without writing. Ported from task-db's `src/idem/lookup.rs`.
//!
//! **WHY IT EXISTS.** `wiki` reads a page before it edits or removes it, so a
//! same-key retry whose first attempt was applied can fail that read before
//! this store ever sees the key. This RPC lets `wiki` ask the ledger first, so
//! the retry is replayed (D9) rather than refused.
//!
//! **A READ, NOT A WRITE TRANSACTION.** One autocommit `SELECT` on the primary
//! key, at READ COMMITTED, which sees the latest committed claim. It takes no
//! lock: it writes nothing, so it has no lock to order. A claim still inside
//! an uncommitted write is invisible, and that is a miss rather than a
//! defect: the write that follows a miss is decided at its own claim
//! (`yadgar_store::idem::pg::claim`, ADR-1051 rule 8).
//!
//! **FOUND BY EQUALITY ON `(project_id, user_id, idem_key)` AND NOTHING ELSE.**
//! No page reach takes part, and `owner_reads_own_record` is not required
//! (the proto names only the five page reads for that refusal): the claim is
//! the caller's own record, and the page it names may since have been
//! deleted, which is the case this RPC exists for. A miss reveals only that
//! this caller never claimed this key in this project.
//!
//! **THE DECISION IS THE STORE'S.** `yadgar_store::idem::decide_lookup`
//! (yaadgaar #1167) applies the claim rule to a request that carries no store
//! digest: the rpc first, then the caller fingerprints when the claim stores
//! one. The refusal texts are the store's own constants.
//!
//! **A MISS IS OK WITH THE ONEOF UNSET**, never an error status.

use prost::Message;
use tonic::Status;
use yadgar_dial::Deadline;
use yadgar_store::idem;

use crate::pb::yadgar::wiki::v1::lookup_write_response::Outcome;
use crate::pb::yadgar::wiki::v1::{LookupWriteRequest, LookupWriteResponse, WriteRpc};
use crate::service::WikiDb;
use crate::sql::{internal, scope_of};
use crate::txn;
use crate::write::{validate, CREATE_WIKI_PAGE, DELETE_WIKI_PAGE, UPDATE_WIKI_PAGE};

/// One claim as stored: `rpc`, `response`, `caller_fingerprint`.
type Recorded = (String, Vec<u8>, Option<Vec<u8>>);

impl WikiDb {
    pub(crate) async fn lookup(
        &self,
        req: LookupWriteRequest,
        deadline: Deadline,
    ) -> Result<LookupWriteResponse, Status> {
        // EVERY REFUSAL BEFORE ANY DATABASE ACCESS.
        let scope = scope_of(&req.scope)?;
        let key = validate::key(req.idempotency.as_ref())?;
        // A write with no key records no claim, so a lookup of one could only
        // miss, and a caller that sends one has a bug a silent miss would hide.
        if key.is_empty() {
            return Err(Status::invalid_argument(
                "idempotency.key is required on a lookup",
            ));
        }
        let rpc = match WriteRpc::try_from(req.rpc) {
            Ok(WriteRpc::CreateWikiPage) => CREATE_WIKI_PAGE,
            Ok(WriteRpc::UpdateWikiPage) => UPDATE_WIKI_PAGE,
            Ok(WriteRpc::DeleteWikiPage) => DELETE_WIKI_PAGE,
            Ok(WriteRpc::Unspecified) | Err(_) => {
                return Err(Status::invalid_argument(format!(
                    "rpc {} is not a WriteRpc this store records",
                    req.rpc
                )))
            }
        };
        // REQUIRED here, where an update or delete takes it as optional: a
        // lookup that cannot be compared would bypass D9's refusal of a
        // different request (ADR-1051 alternative D).
        let caller = validate::caller_fingerprint(&req.caller_fingerprint)?.ok_or_else(|| {
            Status::invalid_argument("caller_fingerprint is required on a lookup, exactly 32 bytes")
        })?;

        let mut held = txn::acquire(&self.pool, deadline).await?;
        let found: Option<Recorded> = sqlx::query_as(
            "SELECT rpc, response, caller_fingerprint FROM wiki_write
              WHERE project_id = $1 AND user_id = $2 AND idem_key = $3",
        )
        .bind(&scope.project_id)
        .bind(&scope.user_id)
        .bind(key)
        .fetch_optional(held.conn())
        .await
        .map_err(internal)?;
        let Some(row) = found else {
            return Ok(LookupWriteResponse { outcome: None });
        };

        let outcome = match rpc {
            CREATE_WIKI_PAGE => Outcome::Create(decide(row, rpc, &caller)?),
            UPDATE_WIKI_PAGE => Outcome::Update(decide(row, rpc, &caller)?),
            _ => Outcome::Delete(decide(row, rpc, &caller)?),
        };
        Ok(LookupWriteResponse {
            outcome: Some(outcome),
        })
    }
}

/// Decide a recorded claim against a lookup with the store's rule
/// (`idem::decide_lookup`): refuse it, or return the outcome exactly as
/// recorded.
///
/// The rpc first: decoding a stored `CreateWikiPageResponse` as a
/// `DeleteWikiPageResponse` would succeed and mean nothing. Then the caller
/// fingerprints, when the claim stores one. A claim that stores none (a write
/// sent without one) has nothing to compare and replays: the lookup carries no
/// store digest, as task-db's does not.
fn decide<T: Message + Default>(row: Recorded, rpc: &str, caller: &[u8; 32]) -> Result<T, Status> {
    let (stored_rpc, response, stored_caller) = row;
    let response =
        match idem::decide_lookup(&stored_rpc, response, stored_caller.as_deref(), rpc, caller) {
            idem::Claimed::Replay(response) => response,
            idem::Claimed::DifferentOperation => {
                return Err(Status::invalid_argument(idem::DIFFERENT_OPERATION))
            }
            idem::Claimed::Differs => {
                return Err(Status::invalid_argument(idem::DIFFERENT_REQUEST))
            }
            // `decide_lookup` never answers Fresh: a miss returned above.
            idem::Claimed::Fresh => return Err(internal_fresh()),
        };
    T::decode(response.as_slice()).map_err(|e| {
        tracing::error!(error = %e, "wiki-db stored a claim it cannot decode");
        Status::internal("storage error")
    })
}

fn internal_fresh() -> Status {
    tracing::error!("idem::decide_lookup answered Fresh for a stored claim");
    Status::internal("storage error")
}

#[cfg(test)]
mod tests {
    use super::decide;
    use crate::pb::yadgar::wiki::v1::DeleteWikiPageResponse;

    fn row(rpc: &str, caller: Option<[u8; 32]>) -> super::Recorded {
        (rpc.into(), Vec::new(), caller.map(|c| c.to_vec()))
    }

    #[test]
    fn the_rpc_decides_first() {
        let err = decide::<DeleteWikiPageResponse>(
            row("UpdateWikiPage", None),
            "DeleteWikiPage",
            &[1; 32],
        )
        .unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    }

    #[test]
    fn a_stored_caller_must_match_and_none_replays() {
        let rpc = "DeleteWikiPage";
        assert!(decide::<DeleteWikiPageResponse>(row(rpc, Some([1; 32])), rpc, &[1; 32]).is_ok());
        assert!(decide::<DeleteWikiPageResponse>(row(rpc, None), rpc, &[9; 32]).is_ok());
        let err =
            decide::<DeleteWikiPageResponse>(row(rpc, Some([1; 32])), rpc, &[2; 32]).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument);
    }
}
