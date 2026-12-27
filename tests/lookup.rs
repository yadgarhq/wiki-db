//! `LookupWrite` (ADR-1051): a read of the claim ledger by key, rpc and
//! caller fingerprint, as task-db's. A miss is OK with the outcome unset.

mod support;

use support::wiki::*;
use support::World;
use tonic::Code;
use yadgar_wiki_db::pb::yadgar::wiki::v1::lookup_write_response::Outcome;
use yadgar_wiki_db::pb::yadgar::wiki::v1::WriteRpc;

#[tokio::test]
async fn a_committed_update_is_found_by_key_rpc_and_fingerprint() {
    let world = World::fresh("wiki_db_lookup_update").await;
    let id = world.created(&s1(), runbook()).await;
    let recorded = world
        .update_with(Update {
            scope: &s1(),
            id: &id,
            expect_version: 1,
            page: content("c2"),
            paths: &["content"],
            key: "k5",
            caller: fingerprint(1),
        })
        .await
        .expect("update");
    let found = world
        .lookup(&s1(), "k5", WriteRpc::UpdateWikiPage, fingerprint(1))
        .await
        .expect("lookup");
    assert_eq!(found.outcome, Some(Outcome::Update(recorded)));
}

#[tokio::test]
async fn a_key_never_used_is_ok_with_no_outcome() {
    let world = World::fresh("wiki_db_lookup_miss").await;
    let found = world
        .lookup(&s1(), "never", WriteRpc::UpdateWikiPage, fingerprint(1))
        .await
        .expect("a miss is OK");
    assert_eq!(found.outcome, None);
}

#[tokio::test]
async fn another_users_claim_under_the_same_key_is_a_miss() {
    let world = World::fresh("wiki_db_lookup_other_user").await;
    let id = world.created(&s1(), runbook()).await;
    world
        .delete_with(&s1(), &id, 1, "k", fingerprint(1))
        .await
        .expect("delete");
    let found = world
        .lookup(&u2_in(P_A), "k", WriteRpc::DeleteWikiPage, fingerprint(1))
        .await
        .expect("lookup");
    assert_eq!(found.outcome, None, "the claim is keyed on the caller");
}

#[tokio::test]
async fn an_empty_key_unspecified_rpc_or_short_fingerprint_is_invalid_argument() {
    let world = World::fresh("wiki_db_lookup_refusals").await;
    let cases = [
        (
            "",
            WriteRpc::UpdateWikiPage,
            fingerprint(1),
            "idempotency.key",
        ),
        ("k", WriteRpc::Unspecified, fingerprint(1), "rpc"),
        (
            "k",
            WriteRpc::UpdateWikiPage,
            vec![1; 31],
            "caller_fingerprint",
        ),
        (
            "k",
            WriteRpc::UpdateWikiPage,
            Vec::new(),
            "caller_fingerprint",
        ),
    ];
    for (key, rpc, caller, field) in cases {
        let status = world
            .lookup(&s1(), key, rpc, caller)
            .await
            .expect_err(field);
        assert_eq!(status.code(), Code::InvalidArgument, "{field}: {status:?}");
        assert!(status.message().contains(field), "{field}: {status:?}");
    }
}

#[tokio::test]
async fn a_key_that_claimed_a_create_is_refused_for_an_update() {
    let world = World::fresh("wiki_db_lookup_other_rpc").await;
    world
        .create_keyed(&s1(), runbook(), "k3")
        .await
        .expect("create");
    let status = world
        .lookup(&s1(), "k3", WriteRpc::UpdateWikiPage, fingerprint(1))
        .await
        .expect_err("another rpc");
    assert_eq!(status.code(), Code::InvalidArgument);
    // The create itself is found: its claim stores no caller fingerprint, so
    // there is nothing to compare and it replays.
    let found = world
        .lookup(&s1(), "k3", WriteRpc::CreateWikiPage, fingerprint(9))
        .await
        .expect("lookup");
    assert!(
        matches!(found.outcome, Some(Outcome::Create(_))),
        "{found:?}"
    );
}

#[tokio::test]
async fn another_caller_fingerprint_is_refused() {
    let world = World::fresh("wiki_db_lookup_other_caller").await;
    let id = world.created(&s1(), runbook()).await;
    world
        .delete_with(&s1(), &id, 1, "k", fingerprint(1))
        .await
        .expect("delete");
    let status = world
        .lookup(&s1(), "k", WriteRpc::DeleteWikiPage, fingerprint(2))
        .await
        .expect_err("F2 against a claim of F1");
    assert_eq!(status.code(), Code::InvalidArgument);
    let found = world
        .lookup(&s1(), "k", WriteRpc::DeleteWikiPage, fingerprint(1))
        .await
        .expect("F1");
    assert!(
        matches!(found.outcome, Some(Outcome::Delete(_))),
        "{found:?}"
    );
}

#[tokio::test]
async fn a_lookup_needs_no_owner_setting_it_reads_no_page() {
    let world = World::fresh("wiki_db_lookup_no_setting").await;
    let mut unstated = s1();
    unstated.owner_reads_own_record = None;
    let found = world
        .lookup(&unstated, "k", WriteRpc::CreateWikiPage, fingerprint(1))
        .await
        .expect("not one of the five reads that refuse it");
    assert_eq!(found.outcome, None);
}
