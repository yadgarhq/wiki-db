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
