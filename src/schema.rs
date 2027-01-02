//! This module's migrations. `yadgar-store` runs them; it never holds them (D7).
//!
//! Migrations are APPENDED, never edited. A store that has applied version 1
//! never applies it again, and `yadgar-store` refuses to boot when an applied
//! migration's bytes changed, so `tests/migrations_frozen.rs` pins each digest.
//!
//! PostgreSQL 17 or later (ADR-1638), through `yadgar_store::migrate::pg`: one
//! migration and its ledger row are one transaction.
//!
//! **IDS, NAMES AND KEYS ARE `COLLATE "C"`.** ADR-1808 asks every column
//! compared as an identifier or key to compare byte for byte, and ADR-1670
//! asks the same of `wiki_page.name`. On PostgreSQL a deterministic collation
//! already compares equal only byte-equal strings. `"C"` is stated anyway, for
//! ORDER: it sorts by byte, so W3's keyset pages by `id` do not depend on the
//! locale the cluster was initialised with.

use yadgar_store::migrate::{Migration, MigrationError, MigrationSet};

pub fn migrations() -> Result<MigrationSet, MigrationError> {
    MigrationSet::new(vec![
        create_wiki_page(),
        create_wiki_page_version(),
        wiki_write_claim(),
        create_wiki_page_chunk(),
        wiki_page_chunk_bm25(),
        team_id_at_most_96(),
        forget_enqueued_at(),
        erase_started_at(),
        wiki_page_deleted_at_index(),
        wiki_write_created_at_index(),
    ])
}

/// The page row (plan, Design "Schema" 1).
///
/// - The `Meta` envelope is memory-db's, so task-db's widths translated to
///   PostgreSQL: `id` 96, `project_id` 255, the user and team ids 64.
/// - `visibility` is `SMALLINT`, PostgreSQL having no `TINYINT`. No CHECK
///   narrows it: W3 validates the value, and PROJECT is 4 (ADR-1818).
/// - `name` is at most 255 code points, may be empty, and is matched byte for
///   byte (ADR-1670). `title` is at most 256 code points. `varchar(n)` counts
///   characters, which is the code-point bound.
/// - `content` is `TEXT`: the 1,048,576-byte bound is W3's (ADR-1679), and a
///   large body is stored out of line (TOAST).
/// - `content_bytes` is the UTF-8 length of `content`, written on every write.
///   Summaries read it, never `octet_length(content)`, which would de-TOAST
///   every body a list touches (D48).
/// - `tags` is a JSON array of tag ids, never names (ADR-1796); `links` a JSON
///   array of URNs.
/// - `(project_id, id)` is the keyset index. `(project_id, name, id)` is the
///   D42 name index, NOT unique: several pages may share a name. It is not
///   covering (ADR-1670).
fn create_wiki_page() -> Migration {
    Migration {
        version: 1,
        name: "create_wiki_page".into(),
        sql: r#"CREATE TABLE wiki_page (
                  id            VARCHAR(96)  COLLATE "C" PRIMARY KEY,
                  version       BIGINT       NOT NULL CHECK (version >= 1),
                  project_id    VARCHAR(255) COLLATE "C" NOT NULL,
                  owner_user_id VARCHAR(64)  COLLATE "C" NOT NULL,
                  team_id       VARCHAR(64)  COLLATE "C" NOT NULL DEFAULT '',
                  visibility    SMALLINT     NOT NULL,
                  created_by    VARCHAR(64)  COLLATE "C" NOT NULL,
                  updated_by    VARCHAR(64)  COLLATE "C" NOT NULL,
                  created_at    TIMESTAMPTZ  NOT NULL,
                  updated_at    TIMESTAMPTZ  NOT NULL,
                  deleted_at    TIMESTAMPTZ  NULL,
                  name          VARCHAR(255) COLLATE "C" NOT NULL DEFAULT '',
                  title         VARCHAR(256) NOT NULL,
                  content       TEXT         NOT NULL,
                  category      VARCHAR(64)  NOT NULL DEFAULT '',
                  tags          JSONB        NOT NULL DEFAULT '[]',
                  links         JSONB        NOT NULL DEFAULT '[]',
                  content_bytes INTEGER      NOT NULL CHECK (content_bytes >= 0)
              );
              CREATE INDEX wiki_page_project_id ON wiki_page (project_id, id);
              CREATE INDEX wiki_page_project_name ON wiki_page (project_id, name, id);"#
            .into(),
    }
}

/// One row per page version (plan, Design "Schema" 2): the full state of the
/// page AT that version, version 1 being the create (ADR-1668).
///
/// - **NO FOREIGN KEY** to `wiki_page`. The page row is never physically
///   removed on the request path (D26), and a foreign-key check would lock the
///   page row. So nothing cascades: W11's erasure deletes the version rows
///   first, in bounded batches, and the page row last.
/// - The columns are the page's own widths and collations, because every row is
///   copied from the page row (`INSERT ... SELECT`, plan "Transactions" 3).
fn create_wiki_page_version() -> Migration {
    Migration {
        version: 2,
        name: "create_wiki_page_version".into(),
        sql: r#"CREATE TABLE wiki_page_version (
                  page_id       VARCHAR(96)  COLLATE "C" NOT NULL,
                  version       BIGINT       NOT NULL CHECK (version >= 1),
                  name          VARCHAR(255) COLLATE "C" NOT NULL,
                  title         VARCHAR(256) NOT NULL,
                  content       TEXT         NOT NULL,
                  content_bytes INTEGER      NOT NULL CHECK (content_bytes >= 0),
                  category      VARCHAR(64)  NOT NULL,
                  tags          JSONB        NOT NULL,
                  links         JSONB        NOT NULL,
                  updated_by    VARCHAR(64)  COLLATE "C" NOT NULL,
                  created_at    TIMESTAMPTZ  NOT NULL,
                  PRIMARY KEY (page_id, version)
              )"#
        .into(),
    }
}

/// The idempotency claim table, in the shape `yadgar-store`'s claim unit reads
/// and writes on PostgreSQL (`idem::pg`, ADR-1620). wiki-db copies none of the
/// claim code (plan, Schema 3; WO14).
///
/// - `idem_key` is `VARCHAR(255)`: `wiki` passes the caller's key unchanged.
/// - `rpc` is `VARCHAR(32)`: the longest RPC name, `ListWikiPageVersions`, is 20.
/// - `response` is `BYTEA NOT NULL`, the recorded outcome: the unit inserts
///   `''::bytea` with the claim and records the answer into it.
/// - Both fingerprints are nullable and exactly 32 bytes when set (SHA-256).
/// - `created_at` is non-null from the first migration, for W11's claim sweep.
fn wiki_write_claim() -> Migration {
    Migration {
        version: 3,
        name: "wiki_write_claim".into(),
        sql: r#"CREATE TABLE wiki_write (
                  project_id          VARCHAR(255) COLLATE "C" NOT NULL,
                  user_id             VARCHAR(64)  COLLATE "C" NOT NULL,
                  idem_key            VARCHAR(255) COLLATE "C" NOT NULL,
                  rpc                 VARCHAR(32)  NOT NULL,
                  response            BYTEA        NOT NULL,
                  request_fingerprint BYTEA        NULL
                                      CHECK (octet_length(request_fingerprint) = 32),
                  caller_fingerprint  BYTEA        NULL
                                      CHECK (octet_length(caller_fingerprint) = 32),
                  created_at          TIMESTAMPTZ  NOT NULL DEFAULT now(),
                  PRIMARY KEY (project_id, user_id, idem_key)
              )"#
        .into(),
    }
}

/// The chunks of each page's CURRENT version (W9; plan, Design "Chunks and
/// search"; ADR-1679: "wiki-db keeps a chunk table for the current version of
/// each page only"). ONE statement, so the argocd E4 classifier can judge it.
///
/// - Written in the page's own write transaction: each create or update
///   deletes the page's rows and inserts the new version's (`crate::write`).
///   So a row's `version` always equals its page's, and a search keeps only
///   rows where it does.
/// - `(page_id, ordinal)` is the key: `ordinal` counts from 0 in content
///   order, and the chunk texts in ordinal order are the content.
/// - `heading_level` is 0 before the first heading, else 1 to 6.
/// - `heading_path` is a JSON array of the enclosing heading texts, outer
///   first. `anchor` is the section's unique anchor, `''` before the first
///   heading; `COLLATE "C"` as every key here (ADR-1808), since a section read
///   matches it byte for byte.
/// - `text_sha256` is the SHA-256 of `text`, the changed-chunk key a later
///   re-embed reads (D17).
/// - `search_text` is the page title, the heading path and the chunk text,
///   one per line, so a title-only match finds the page. The BM25 index
///   (migration 5) is on it.
/// - **NO FOREIGN KEY** to `wiki_page`, as `wiki_page_version` has none: a
///   foreign-key check would lock the page row, and W11's erasure deletes
///   these rows before the page row.
fn create_wiki_page_chunk() -> Migration {
    Migration {
        version: 4,
        name: "create_wiki_page_chunk".into(),
        sql: r#"CREATE TABLE wiki_page_chunk (
                  page_id       VARCHAR(96)  COLLATE "C" NOT NULL,
                  version       BIGINT       NOT NULL CHECK (version >= 1),
                  ordinal       INTEGER      NOT NULL CHECK (ordinal >= 0),
                  heading_level SMALLINT     NOT NULL CHECK (heading_level BETWEEN 0 AND 6),
                  heading_path  JSONB        NOT NULL,
                  anchor        TEXT         COLLATE "C" NOT NULL,
                  text          TEXT         NOT NULL,
                  text_sha256   BYTEA        NOT NULL CHECK (octet_length(text_sha256) = 32),
                  search_text   TEXT         NOT NULL,
                  PRIMARY KEY (page_id, ordinal)
              )"#
        .into(),
    }
}

/// The pg_textsearch BM25 index `SearchWikiPages` scores with (ADR-1638,
/// ADR-1679). The DDL is the pg_textsearch README's at the version P10b ships
/// (1.6.1), as memory-db's migration 3.
///
/// - `text_config = 'english'`, memory-db's first choice (ADR-1825). ADR-1895's
///   Persian normalisation is memory-db's rule and is not taken here; a change
///   of language is a new index, so a new migration.
/// - THE INDEX ONLY. The `pg_textsearch` extension is the chart's to create
///   (ADR-1821): the app role is not a superuser. The boot requires
///   `fulltext-bm25` before it migrates, so a database without the extension
///   is refused naming it, never half-migrated.
/// - The name is [`crate::search::BM25_INDEX`]: `to_bm25query` takes it.
fn wiki_page_chunk_bm25() -> Migration {
    Migration {
        version: 5,
        name: "wiki_page_chunk_bm25".into(),
        sql: "CREATE INDEX wiki_page_chunk_bm25 ON wiki_page_chunk USING bm25 (search_text) \
              WITH (text_config = 'english')"
            .into(),
    }
}

/// `wiki_page.team_id` holds every legal team id (yaadgaar #1523).
///
/// A team id is `yadgar:team:` plus a name of up to 63 characters: 75 code
/// points. iam-db's `iam_team.id` and the `scope.team_ids` bound
/// (`write::validate::MAX_TEAM_ID`) are 96. Migration 1 made this
/// column 64, so a team whose name is longer than 52 characters could not own a
/// TEAM page. 96, not 75: the column then holds every id the scope check
/// admits, and a later change to the name rule needs no second migration.
///
/// - **`COLLATE "C"` IS RESTATED.** `ALTER COLUMN ... TYPE` without a COLLATE
///   gives the column the new type's default collation, the database's. With
///   the collation unchanged, a wider `varchar` is binary-coercible, so
///   PostgreSQL rewrites no row and rebuilds no index (none names the column).
/// - `NOT NULL` and `DEFAULT ''` are kept by the ALTER.
/// - Every stored value is at most 64 code points and fits.
/// - argocd E4 (ADR-1099) admits only `ADD COLUMN` among `ALTER TABLE`
///   clauses, so the pin that carries this needs a hand pin.
fn team_id_at_most_96() -> Migration {
    Migration {
        version: 6,
        name: "team_id_at_most_96".into(),
        sql: r#"ALTER TABLE wiki_page ALTER COLUMN team_id TYPE VARCHAR(96) COLLATE "C""#.into(),
    }
}

/// The forget marker (wiki plan WO10 (f2), ADR-1918, yaadgaar #1505).
///
/// NULL until `wiki` records, through `RecordForgetEnqueued`, that graph was
/// told to forget the page, or that it runs with graph enqueueing off
/// (mark-only). Every delete sets it NULL in its own statement
/// (`crate::write::cas`). W11's tombstone sweep erases no tombstone whose
/// marker is NULL.
///
/// - The plan put the column in migration 1. Migration 1 had shipped without
///   it and is frozen, so it is added here.
/// - Every row, tombstones included, starts NULL. A tombstone from before this
///   migration is listed by `ListPendingForgets` and marked by the first loop
///   tick, as any other.
/// - ONE `ADD COLUMN`, nullable with no default, so PostgreSQL rewrites no row
///   and argocd E4 (ADR-1099) admits it.
/// - No index. `ListPendingForgets` walks the primary key in `id` order; a
///   partial index is a later migration if the tombstone count ever needs one.
fn forget_enqueued_at() -> Migration {
    Migration {
        version: 7,
        name: "forget_enqueued_at".into(),
        sql: "ALTER TABLE wiki_page ADD COLUMN forget_enqueued_at TIMESTAMPTZ NULL".into(),
    }
}

/// The erase guard (wiki plan W11, Design "Tombstone erasure": "A restore
/// racing an erase").
///
/// NULL until the tombstone sweep's first batch for a page sets it, under the
/// page's row lock (`crate::sweep`). Every later batch picks that page first,
/// whatever its forget marker, so a started erase finishes. SD-W2's sync
/// restore matches only rows whose `erase_started_at` is NULL, so a page being
/// erased is never revived with part of its history.
///
/// - ONE `ADD COLUMN`, nullable with no default, as migration 7: PostgreSQL
///   rewrites no row and argocd E4 (ADR-1099) admits it.
/// - No index here. Migration 9 adds the one the sweep's pick reads.
fn erase_started_at() -> Migration {
    Migration {
        version: 8,
        name: "erase_started_at".into(),
        sql: "ALTER TABLE wiki_page ADD COLUMN erase_started_at TIMESTAMPTZ NULL".into(),
    }
}

/// The tombstone sweep's index (yaadgaar #1548): the pick's `deleted_at < $1`
/// reads it instead of the table. ONE statement, one plain btree.
///
/// - NOT a partial index (`WHERE deleted_at IS NOT NULL`). argocd's E4
///   classifier admits `CREATE INDEX ... USING btree (column)` as class B and
///   refuses `WHERE`, so a partial index would need a human gate (as memory-db
///   migration 10, yaadgaar #1432). The plain index also holds a NULL entry per
///   live page; a range scan on `deleted_at < $1` skips them.
/// - Not `CONCURRENTLY`: `yadgar-store` runs each migration in a transaction.
fn wiki_page_deleted_at_index() -> Migration {
    Migration {
        version: 9,
        name: "wiki_page_deleted_at_index".into(),
        sql: "CREATE INDEX wiki_page_deleted_at ON wiki_page USING btree (deleted_at)".into(),
    }
}

/// The claim sweep's index (yaadgaar #1548): the sweep's `created_at < $1`
/// reads it instead of the table. The sweep filters on no other column, so the
/// key is `created_at` alone. ONE statement, one plain btree (E4 class B).
fn wiki_write_created_at_index() -> Migration {
    Migration {
        version: 10,
        name: "wiki_write_created_at_index".into(),
        sql: "CREATE INDEX wiki_write_created_at ON wiki_write USING btree (created_at)".into(),
    }
}
