//! Every migration wiki-db has shipped stays byte for byte as it shipped
//! (the rule task-db learned in yaadgaar #488 and #249).
//!
//! `yadgar-store` records a SHA-256 of each applied migration's exact bytes and
//! refuses to boot when a recorded digest differs from the binary's. So a
//! cosmetic edit to an applied migration (a re-indent, a move to another
//! module, a change to a `format!` constant its SQL is built from) reaches no
//! deployed store as new SQL and instead stops every one of them booting.
//!
//! The digests are of each migration's SQL as the PR that added it shipped it.
//! They are literals, never derived at run time. The comparison uses
//! `Migration::checksum`, the same function the boot check calls, so this test
//! and the boot refusal cannot disagree about what a digest is.

use yadgar_store::migrate::Migration;
use yadgar_wiki_db::schema;

const FROZEN: [(u64, &str, &str); 10] = [
    (
        1,
        "create_wiki_page",
        "3567386a3e1ccca62b194ae9636d777faa66db9d91aa14228ffef4a1a44d7a54",
    ),
    (
        2,
        "create_wiki_page_version",
        "15e111c1206fc2f5347efadd4cb28de29189f9a87c07e5a38e5d8374c310f1b6",
    ),
    (
        3,
        "wiki_write_claim",
        "c625f2500c0afa8a994eb9327eebddf4a0f74f2f516ad92834d0765155aae9b8",
    ),
    (
        4,
        "create_wiki_page_chunk",
        "b825cd05770bf95787d8ee553525d62ae8361dd37e33a18d62762ebbf10d1e83",
    ),
    (
        5,
        "wiki_page_chunk_bm25",
        "f7a8f147f5c594fa35e57c8624c58aa119007a945e4b52bc345bb6e2977e329a",
    ),
    (
        6,
        "team_id_at_most_96",
        "57b10bbb262efbfdbf354f36e6fea2cbcc3163661ac000a282e4025fc72a5e12",
    ),
    (
        7,
        "forget_enqueued_at",
        "9e95ce01761194e38ccbebc099f87d24392bc0816ed46aa39473d10630926587",
    ),
    (
        8,
        "erase_started_at",
        "77f65f1f94922b066e715a0484d5e7d5438fa05973d5adaa62ce5e314fc0a69f",
    ),
    (
        9,
        "wiki_page_deleted_at_index",
        "0f7c3fa167a6e8c6ce1ef077dbc59d1d721d7ffaf41e79295a35ea05bad2de0e",
    ),
    (
        10,
        "wiki_write_created_at_index",
        "4322f648e13a9b5a3ea0ca4d6f5244d72ad933db6d91cf4c60c156b151cc3ab5",
    ),
];

/// The comparison itself, over any list of migrations, so a test can hand it
/// an edited copy and watch it refuse.
fn check(all: &[&Migration]) -> Result<(), String> {
    for (version, name, digest) in FROZEN {
        let m = all
            .iter()
            .find(|m| m.version == version)
            .ok_or_else(|| format!("migration {version} is gone"))?;
        if m.name != name {
            return Err(format!("migration {version} was renamed"));
        }
        if m.checksum() != digest {
            return Err(format!("migration {version} ({name}) was edited"));
        }
    }
    Ok(())
}

#[test]
fn every_shipped_migration_is_unchanged() {
    let set = schema::migrations().expect("set");
    let all: Vec<_> = set.pending_after(0).collect();
    if let Err(e) = check(&all) {
        panic!("{e}");
    }
}

/// The W2 criterion: edit the text of migration 1 and the check fails. One
/// trailing space is enough, which is the whole point.
#[test]
fn an_edit_to_migration_1_fails_the_check() {
    let set = schema::migrations().expect("set");
    let mut edited: Vec<Migration> = set.pending_after(0).cloned().collect();
    edited[0].sql.push(' ');
    let all: Vec<&Migration> = edited.iter().collect();
    assert_eq!(
        check(&all),
        Err("migration 1 (create_wiki_page) was edited".to_string())
    );
}

#[test]
fn the_set_holds_exactly_the_frozen_migrations() {
    // A new migration is added here deliberately, with its digest, in the PR
    // that adds it. Forgetting to is the failure this assertion names.
    let set = schema::migrations().expect("set");
    let expected: Vec<u64> = FROZEN.iter().map(|(v, _, _)| *v).collect();
    assert_eq!(set.versions(), expected);
}
