//! The schema: migrations 1 to 3 (W2 of `plans/the-wiki-module.md`, Design
//! "Schema" items 1-3), migrations 4 and 5 (W9: the chunk table and its BM25
//! index), and the constraints PostgreSQL enforces itself (D82: a contract
//! binds where it is enforced).
//!
//! Every insert here goes straight to the table. W2 has no RPC that writes a
//! row, and the point is what the ENGINE refuses, whoever the writer is.

mod support;

use sqlx::PgPool;
use support::World;

/// PostgreSQL's SQLSTATEs for the ways a row is refused here.
///
/// `23514` is `check_violation`. `22001` is `string_data_right_truncation`: a
/// value wider than its `VARCHAR` is refused, never cut. `23505` is
/// `unique_violation`.
const CHECK_FAILED: &str = "23514";
const TOO_LONG: &str = "22001";
const DUPLICATE: &str = "23505";

fn code(err: &sqlx::Error) -> String {
    err.as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.into_owned())
        .unwrap_or_else(|| panic!("not a PostgreSQL refusal: {err}"))
}

/// One column as `information_schema.columns` reports it.
#[derive(Debug, PartialEq)]
struct Column {
    data_type: String,
    nullable: bool,
    default: Option<String>,
    max_length: Option<i32>,
    collation: Option<String>,
}

async fn column(pool: &PgPool, table: &str, name: &str) -> Column {
    let (data_type, nullable, default, max_length, collation): (
        String,
        String,
        Option<String>,
        Option<i32>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text, column_default::text, \
         character_maximum_length::int, collation_name::text \
         FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2",
    )
    .bind(table)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|e| panic!("{table}.{name} is not a column: {e}"));
    Column {
        data_type,
        nullable: nullable == "YES",
        default,
        max_length,
        collation,
    }
}

/// The columns of index `index`, in key order, read from the catalogue rather
/// than matched in `pg_indexes.indexdef` text.
async fn index_columns(pool: &PgPool, index: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT a.attname::text FROM pg_index i \
         JOIN pg_class c ON c.oid = i.indexrelid \
         JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, n) ON true \
         JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
         WHERE c.relname = $1 ORDER BY k.n",
    )
    .bind(index)
    .fetch_all(pool)
    .await
    .expect("index columns")
}

/// One index on a table: its name, whether it is unique, whether it is the
/// primary key, and its columns in key order.
#[derive(Debug)]
struct Index {
    unique: bool,
    primary: bool,
    columns: Vec<String>,
}

/// Every index on `table`, from `pg_indexes` (W2 criterion 3 names it), with
/// the flags and the column order read from `pg_index`.
async fn indexes(pool: &PgPool, table: &str) -> Vec<Index> {
    let rows: Vec<(String, bool, bool)> = sqlx::query_as(
        "SELECT x.indexname::text, i.indisunique, i.indisprimary FROM pg_indexes x \
         JOIN pg_class c ON c.relname = x.indexname \
         JOIN pg_index i ON i.indexrelid = c.oid \
         WHERE x.schemaname = current_schema() AND x.tablename = $1 ORDER BY x.indexname",
    )
    .bind(table)
    .fetch_all(pool)
    .await
    .expect("indexes");
    let mut out = Vec::new();
    for (name, unique, primary) in rows {
        let columns = index_columns(pool, &name).await;
        out.push(Index {
            unique,
            primary,
            columns,
        });
    }
    out
}

async fn insert_page(pool: &PgPool, id: &str, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility, created_by, \
         updated_by, created_at, updated_at, name, title, content, content_bytes) \
         VALUES ($1, 1, 'p', 'u', 1, 'u', 'u', now(), now(), $2, 't', 'c', 1)",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn insert_claim(pool: &PgPool, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO wiki_write (project_id, user_id, idem_key, rpc, response) \
         VALUES ('p', 'u', $1, 'CreateWikiPage', ''::bytea)",
    )
    .bind(key)
    .execute(pool)
    .await
    .map(|_| ())
}

/// W2 criterion 1, and W9: migrations apply on an empty database and the four
/// tables exist.
#[tokio::test]
async fn an_empty_database_boots_to_migration_10_with_the_four_tables() {
    let w = World::fresh("wiki_db_migration_boot").await;
    assert_eq!(w.applied, 10, "migrations 1-10 apply, and no other");
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT table_name::text FROM information_schema.tables \
         WHERE table_schema = current_schema() \
         AND table_name IN ('wiki_page', 'wiki_page_version', 'wiki_write', \
                            'wiki_page_chunk') \
         ORDER BY table_name",
    )
    .fetch_all(&w.pool)
    .await
    .expect("tables");
    assert_eq!(
        tables,
        [
            "wiki_page",
            "wiki_page_chunk",
            "wiki_page_version",
            "wiki_write"
        ]
    );
}

/// W9 criterion: `wiki_page_chunk` has the plan's columns, primary key
/// `(page_id, ordinal)`, and `pg_indexes` lists a pg_textsearch BM25 index on
/// `search_text`.
#[tokio::test]
async fn the_chunk_table_has_the_plans_columns_key_and_bm25_index() {
    let w = World::fresh("wiki_db_migration_chunk").await;
    let pool = &w.pool;
    for (name, data_type) in [
        ("page_id", "character varying"),
        ("version", "bigint"),
        ("ordinal", "integer"),
        ("heading_level", "smallint"),
        ("heading_path", "jsonb"),
        ("anchor", "text"),
        ("text", "text"),
        ("text_sha256", "bytea"),
        ("search_text", "text"),
    ] {
        let c = column(pool, "wiki_page_chunk", name).await;
        assert_eq!(c.data_type, data_type, "wiki_page_chunk.{name}");
        assert!(!c.nullable, "wiki_page_chunk.{name} is NOT NULL");
    }
    assert_eq!(
        column(pool, "wiki_page_chunk", "page_id")
            .await
            .collation
            .as_deref(),
        Some("C")
    );
    assert_eq!(
        column(pool, "wiki_page_chunk", "anchor")
            .await
            .collation
            .as_deref(),
        Some("C")
    );

    let primary: Vec<Vec<String>> = indexes(pool, "wiki_page_chunk")
        .await
        .into_iter()
        .filter(|i| i.primary)
        .map(|i| i.columns)
        .collect();
    assert_eq!(
        primary,
        [vec!["page_id".to_string(), "ordinal".to_string()]]
    );

    let bm25: Vec<String> = sqlx::query_scalar(
        "SELECT indexdef::text FROM pg_indexes \
         WHERE schemaname = current_schema() AND tablename = 'wiki_page_chunk' \
         AND indexname = 'wiki_page_chunk_bm25'",
    )
    .fetch_all(pool)
    .await
    .expect("pg_indexes");
    assert_eq!(bm25.len(), 1, "{bm25:?}");
    assert!(bm25[0].contains("USING bm25 (search_text)"), "{}", bm25[0]);
    assert_eq!(
        index_columns(pool, "wiki_page_chunk_bm25").await,
        ["search_text"]
    );
}

/// The chunk table's CHECKs: a version below 1, a negative ordinal, a heading
/// level over 6 and a digest that is not 32 bytes are refused by the engine.
#[tokio::test]
async fn the_chunk_table_refuses_what_its_checks_name() {
    let w = World::fresh("wiki_db_migration_chunk_checks").await;
    for (version, ordinal, level, digest) in [
        (0_i64, 0_i32, 0_i16, 32_usize),
        (1, -1, 0, 32),
        (1, 0, 7, 32),
        (1, 0, 0, 31),
    ] {
        let err = sqlx::query(
            "INSERT INTO wiki_page_chunk (page_id, version, ordinal, heading_level, \
             heading_path, anchor, text, text_sha256, search_text) \
             VALUES ('p', $1, $2, $3, '[]', '', 't', $4, 't')",
        )
        .bind(version)
        .bind(ordinal)
        .bind(level)
        .bind(vec![0_u8; digest])
        .execute(&w.pool)
        .await
        .expect_err("refused");
        assert_eq!(
            code(&err),
            CHECK_FAILED,
            "{version} {ordinal} {level} {digest}"
        );
    }
}

/// W2 criterion 2, column by column.
#[tokio::test]
async fn the_page_and_version_columns_have_the_plans_types() {
    let w = World::fresh("wiki_db_migration_columns").await;
    let p = &w.pool;

    for table in ["wiki_page", "wiki_page_version"] {
        let content = column(p, table, "content").await;
        assert_eq!(content.data_type, "text", "{table}.content");
        assert!(!content.nullable, "{table}.content");

        let bytes = column(p, table, "content_bytes").await;
        assert_eq!(bytes.data_type, "integer", "{table}.content_bytes");
        assert!(!bytes.nullable, "{table}.content_bytes must be non-null");
    }

    let name = column(p, "wiki_page", "name").await;
    assert_eq!(name.data_type, "character varying");
    assert_eq!(name.max_length, Some(255));
    assert_eq!(name.collation.as_deref(), Some("C"), "byte-for-byte names");
    assert!(!name.nullable);
    assert_eq!(name.default.as_deref(), Some("''::character varying"));

    let title = column(p, "wiki_page", "title").await;
    assert_eq!(title.data_type, "character varying");
    assert_eq!(title.max_length, Some(256));
    assert!(!title.nullable);

    let deleted = column(p, "wiki_page", "deleted_at").await;
    assert_eq!(deleted.data_type, "timestamp with time zone");
    assert!(deleted.nullable, "deleted_at must be nullable");

    for name in ["tags", "links"] {
        let c = column(p, "wiki_page", name).await;
        assert_eq!(c.data_type, "jsonb", "{name}");
        assert_eq!(c.default.as_deref(), Some("'[]'::jsonb"), "{name}");
    }
    assert_eq!(
        column(p, "wiki_page", "visibility").await.data_type,
        "smallint"
    );
    assert_eq!(column(p, "wiki_page", "version").await.data_type, "bigint");

    let page_id = column(p, "wiki_page_version", "page_id").await;
    assert_eq!(page_id.data_type, "character varying");
    assert_eq!(page_id.max_length, Some(96));
    assert_eq!(page_id.collation.as_deref(), Some("C"));
    assert_eq!(
        column(p, "wiki_page_version", "version").await.data_type,
        "bigint"
    );
}

/// W2 criterion 3: the D42 name index is non-unique on (project_id, name, id),
/// in that order (ADR-1670: "W2 asserts the three-column index."), and the
/// version table's primary key is (page_id, version).
#[tokio::test]
async fn the_name_index_and_the_version_key_are_the_plans() {
    let w = World::fresh("wiki_db_migration_indexes").await;
    let page = indexes(&w.pool, "wiki_page").await;
    let name_index: Vec<_> = page
        .iter()
        .filter(|i| i.columns == ["project_id", "name", "id"])
        .collect();
    assert_eq!(name_index.len(), 1, "{page:?}");
    assert!(!name_index[0].unique, "the name index must not be unique");

    let keyset: Vec<_> = page
        .iter()
        .filter(|i| i.columns == ["project_id", "id"])
        .collect();
    assert_eq!(
        keyset.len(),
        1,
        "the keyset index (project_id, id): {page:?}"
    );

    let primary: Vec<_> = page.iter().filter(|i| i.primary).collect();
    assert_eq!(primary.len(), 1, "{page:?}");
    assert_eq!(primary[0].columns, ["id"]);

    let version = indexes(&w.pool, "wiki_page_version").await;
    let primary: Vec<_> = version.iter().filter(|i| i.primary).collect();
    assert_eq!(primary.len(), 1, "{version:?}");
    assert_eq!(primary[0].columns, ["page_id", "version"]);
}

/// The name index is not unique: two pages in one project may share a name
/// (D42), and a name matches byte for byte (ADR-1670, ADR-1808).
#[tokio::test]
async fn two_pages_may_share_a_name_and_names_compare_by_byte() {
    let w = World::fresh("wiki_db_migration_names").await;
    for (id, name) in [
        ("yadgar:wiki:1", "deploy-notes"),
        ("yadgar:wiki:2", "deploy-notes"),
        ("yadgar:wiki:3", "deploy_notes"),
        ("yadgar:wiki:4", "Deploy-notes"),
        ("yadgar:wiki:5", "deploy-notes "),
    ] {
        insert_page(&w.pool, id, name)
            .await
            .unwrap_or_else(|e| panic!("{id} {name:?}: {e}"));
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM wiki_page WHERE name = 'deploy-notes'")
        .fetch_one(&w.pool)
        .await
        .expect("count");
    assert_eq!(n, 2);
}

/// W2 criterion 4: no foreign key on the version table (Design, Schema 2).
#[tokio::test]
async fn the_version_table_has_no_foreign_key() {
    let w = World::fresh("wiki_db_migration_no_fk").await;
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.table_constraints \
         WHERE table_schema = current_schema() AND table_name = 'wiki_page_version' \
         AND constraint_type = 'FOREIGN KEY'",
    )
    .fetch_one(&w.pool)
    .await
    .expect("constraints");
    assert_eq!(n, 0);
    // And a version row with no page row is stored: nothing checks it.
    sqlx::query(
        "INSERT INTO wiki_page_version (page_id, version, name, title, content, content_bytes, \
         category, tags, links, updated_by, created_at) \
         VALUES ('yadgar:wiki:orphan', 1, '', 't', 'c', 1, '', '[]', '[]', 'u', now())",
    )
    .execute(&w.pool)
    .await
    .expect("no foreign key refuses an orphan version row");
}

/// W2 criterion 5, the columns and the key of the claim table, in the shape
/// `yadgar-store`'s PostgreSQL claim unit (`idem::pg`) reads and writes.
#[tokio::test]
async fn the_wiki_write_columns_and_key_are_the_claim_units() {
    let w = World::fresh("wiki_db_migration_write_columns").await;
    let p = &w.pool;

    let key = column(p, "wiki_write", "idem_key").await;
    assert_eq!(key.data_type, "character varying");
    assert_eq!(key.max_length, Some(255));

    let rpc = column(p, "wiki_write", "rpc").await;
    assert_eq!(rpc.data_type, "character varying");
    assert_eq!(rpc.max_length, Some(32));
    assert!(!rpc.nullable);

    for name in ["request_fingerprint", "caller_fingerprint"] {
        let c = column(p, "wiki_write", name).await;
        assert_eq!(c.data_type, "bytea", "{name}");
        assert!(c.nullable, "{name} must be nullable");
    }

    let response = column(p, "wiki_write", "response").await;
    assert_eq!(response.data_type, "bytea");
    assert!(
        !response.nullable,
        "idem::pg inserts ''::bytea, then records"
    );

    let created = column(p, "wiki_write", "created_at").await;
    assert!(!created.nullable, "created_at feeds W11's claim sweep");

    let write = indexes(p, "wiki_write").await;
    let pk: Vec<_> = write.iter().filter(|i| i.primary).collect();
    assert_eq!(pk.len(), 1, "{write:?}");
    assert_eq!(pk[0].columns, ["project_id", "user_id", "idem_key"]);
}

#[tokio::test]
async fn an_idem_key_of_255_characters_is_stored_and_256_is_refused() {
    let w = World::fresh("wiki_db_migration_idem_key").await;
    insert_claim(&w.pool, &"k".repeat(255))
        .await
        .expect("255 characters is the limit, inclusive");
    let err = insert_claim(&w.pool, &"k".repeat(256))
        .await
        .expect_err("256 characters must be refused");
    assert_eq!(code(&err), TOO_LONG, "{err}");
}

/// A fingerprint is a SHA-256: exactly 32 bytes when it is set. W2 criterion
/// 5 names the 31-byte `caller_fingerprint`; `request_fingerprint` has the
/// same `CHECK`.
#[tokio::test]
async fn a_fingerprint_that_is_not_32_bytes_is_refused() {
    let w = World::fresh("wiki_db_migration_fingerprint").await;
    for column in ["caller_fingerprint", "request_fingerprint"] {
        // AUDIT: `column` is one of two literals above.
        let sql = format!(
            "INSERT INTO wiki_write (project_id, user_id, idem_key, rpc, response, {column}) \
             VALUES ('p', 'u', $1, 'UpdateWikiPage', ''::bytea, $2)"
        );
        for bad in [31, 33] {
            let err = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .bind(format!("bad-{bad}-{column}"))
                .bind(vec![0u8; bad])
                .execute(&w.pool)
                .await
                .expect_err("only 32 bytes is stored");
            assert_eq!(code(&err), CHECK_FAILED, "{column} {bad}: {err}");
        }
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(format!("exact-{column}"))
            .bind(vec![0u8; 32])
            .execute(&w.pool)
            .await
            .unwrap_or_else(|e| panic!("{column}: 32 bytes must be stored: {e}"));
    }
}

/// ADR-1808: a key compares byte for byte. A trailing space and a case
/// variant are two claims, never one.
#[tokio::test]
async fn claim_keys_differing_by_a_trailing_space_or_case_are_distinct() {
    let w = World::fresh("wiki_db_migration_claim_exact").await;
    for key in ["k9", "k9 ", "K9"] {
        insert_claim(&w.pool, key)
            .await
            .unwrap_or_else(|e| panic!("{key:?} is its own claim: {e}"));
    }
    let err = insert_claim(&w.pool, "k9")
        .await
        .expect_err("the same key twice is one claim");
    assert_eq!(code(&err), DUPLICATE, "{err}");
}

/// `version >= 1` and `content_bytes >= 0` are the engine's to refuse, in
/// both tables.
#[tokio::test]
async fn a_version_below_1_or_negative_content_bytes_is_refused() {
    let w = World::fresh("wiki_db_migration_checks").await;
    for (version, bytes) in [(0i64, 1i32), (1, -1)] {
        let err = sqlx::query(
            "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility, \
             created_by, updated_by, created_at, updated_at, title, content, content_bytes) \
             VALUES ('x', $1, 'p', 'u', 1, 'u', 'u', now(), now(), 't', 'c', $2)",
        )
        .bind(version)
        .bind(bytes)
        .execute(&w.pool)
        .await
        .expect_err("refused");
        assert_eq!(
            code(&err),
            CHECK_FAILED,
            "wiki_page {version} {bytes}: {err}"
        );

        let err = sqlx::query(
            "INSERT INTO wiki_page_version (page_id, version, name, title, content, \
             content_bytes, category, tags, links, updated_by, created_at) \
             VALUES ('x', $1, '', 't', 'c', $2, '', '[]', '[]', 'u', now())",
        )
        .bind(version)
        .bind(bytes)
        .execute(&w.pool)
        .await
        .expect_err("refused");
        assert_eq!(
            code(&err),
            CHECK_FAILED,
            "wiki_page_version {version} {bytes}: {err}"
        );
    }
}

/// `"C"` orders by byte, so W3's keyset pages do not depend on the locale the
/// cluster was initialised with: upper case sorts before lower case.
#[tokio::test]
async fn page_ids_sort_by_byte() {
    let w = World::fresh("wiki_db_migration_id_order").await;
    for id in ["b", "a", "B"] {
        insert_page(&w.pool, id, "").await.expect("insert");
    }
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM wiki_page ORDER BY id")
        .fetch_all(&w.pool)
        .await
        .expect("ids");
    assert_eq!(ids, ["B", "a", "b"]);
}

#[tokio::test]
async fn a_second_migrate_applies_nothing() {
    let w = World::fresh("wiki_db_migration_twice").await;
    let again = yadgar_store::migrate::pg::apply(
        &w.pool,
        &yadgar_wiki_db::schema::migrations().expect("set"),
        &support::lock(),
    )
    .await
    .expect("migrate again");
    assert_eq!(again, 10);
}

/// No migration creates an extension (the chart does, ADR-1821), and only
/// migrations 4 and 5 are W9's: migrations 1 to 3 and 6 to 10 hold no chunk table
/// and no text index (plan, Schema 5).
#[test]
fn no_migration_creates_an_extension_and_only_4_and_5_are_w9s() {
    let set = yadgar_wiki_db::schema::migrations().expect("set");
    let mut seen = 0;
    for m in set.pending_after(0) {
        let sql = m.sql.to_ascii_uppercase();
        assert!(
            !sql.contains("CREATE EXTENSION"),
            "migration {} creates an extension",
            m.version
        );
        let w9 = sql.contains("WIKI_PAGE_CHUNK") || sql.contains("USING BM25");
        assert_eq!(w9, (4..=5).contains(&m.version), "migration {}", m.version);
        seen += 1;
    }
    assert_eq!(seen, 10, "the scan read every migration");
}

/// WO10 (f2), yaadgaar #1505: migration 7 adds `wiki_page.forget_enqueued_at`,
/// a nullable `timestamp with time zone`, and a row inserted without it holds
/// NULL.
#[tokio::test]
async fn forget_enqueued_at_is_a_nullable_timestamptz_that_starts_null() {
    let w = World::fresh("wiki_db_migration_forget_marker").await;
    let (data_type, nullable): (String, String) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'wiki_page' \
         AND column_name = 'forget_enqueued_at'",
    )
    .fetch_one(&w.pool)
    .await
    .expect("the column exists");
    assert_eq!(data_type, "timestamp with time zone");
    assert_eq!(nullable, "YES");
    insert_page(&w.pool, "m7", "n").await.expect("insert");
    let null: bool =
        sqlx::query_scalar("SELECT forget_enqueued_at IS NULL FROM wiki_page WHERE id = 'm7'")
            .fetch_one(&w.pool)
            .await
            .expect("read");
    assert!(null);
}

/// W11: migration 8 adds `wiki_page.erase_started_at`, a nullable `timestamp
/// with time zone`, and a row inserted without it holds NULL: no page is being
/// erased until the tombstone sweep's first batch marks it.
#[tokio::test]
async fn erase_started_at_is_a_nullable_timestamptz_that_starts_null() {
    let w = World::fresh("wiki_db_migration_erase_guard").await;
    let (data_type, nullable): (String, String) = sqlx::query_as(
        "SELECT data_type::text, is_nullable::text FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'wiki_page' \
         AND column_name = 'erase_started_at'",
    )
    .fetch_one(&w.pool)
    .await
    .expect("the column exists");
    assert_eq!(data_type, "timestamp with time zone");
    assert_eq!(nullable, "YES");
    insert_page(&w.pool, "m8", "n").await.expect("insert");
    let null: bool =
        sqlx::query_scalar("SELECT erase_started_at IS NULL FROM wiki_page WHERE id = 'm8'")
            .fetch_one(&w.pool)
            .await
            .expect("read");
    assert!(null);
}

/// The index definition of `index` on `table`, or None when there is none.
async fn index_def(pool: &PgPool, table: &str, index: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes \
         WHERE schemaname = current_schema() AND tablename = $1 AND indexname = $2",
    )
    .bind(table)
    .bind(index)
    .fetch_optional(pool)
    .await
    .expect("pg_indexes")
}

/// Migration 9 (yaadgaar #1548): the tombstone sweep's pick filters on
/// `deleted_at < $1`, so it reads an index. A plain btree with no `WHERE`, the
/// shape argocd's E4 classifier admits as class B.
#[tokio::test]
async fn migration_9_indexes_deleted_at() {
    let w = World::fresh("wiki_db_migration_deleted_at_index").await;
    let def = index_def(&w.pool, "wiki_page", "wiki_page_deleted_at")
        .await
        .expect("wiki_page_deleted_at exists");
    assert!(
        def.ends_with("USING btree (deleted_at)"),
        "a plain btree on deleted_at alone: {def}"
    );
}

/// Migration 10 (yaadgaar #1548): the claim sweep's `created_at < $1` reads an
/// index. The sweep filters on no other column.
#[tokio::test]
async fn migration_10_indexes_wiki_write_created_at() {
    let w = World::fresh("wiki_db_migration_wiki_write_index").await;
    let def = index_def(&w.pool, "wiki_write", "wiki_write_created_at")
        .await
        .expect("wiki_write_created_at exists");
    assert!(
        def.ends_with("USING btree (created_at)"),
        "a plain btree on created_at alone: {def}"
    );
}

/// The plan of a sweep statement with a sequential scan forbidden, as text.
/// `$1` is the cutoff and `$2` the batch size; literals stand in for them, so
/// the planner sees constants. An empty table's planner picks a sequential scan
/// whatever indexes exist, so the test forbids it: the plan then names an index
/// only when the statement can use one.
async fn plan_without_seqscan(pool: &PgPool, statement: &str) -> String {
    let sql = statement
        .replace("$1", "now() - interval '30 days'")
        .replace("$2", "10");
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .expect("set");
    let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {sql}")))
        .fetch_all(&mut *tx)
        .await
        .expect("explain");
    tx.rollback().await.expect("rollback");
    lines.join("\n")
}

/// The tombstone pick reads `wiki_page_deleted_at`, not the table.
#[tokio::test]
async fn the_tombstone_pick_can_use_the_deleted_at_index() {
    let w = World::fresh("wiki_db_migration_pick_plan").await;
    let plan = plan_without_seqscan(&w.pool, yadgar_wiki_db::sweep::PICK_STATEMENT).await;
    assert!(plan.contains("wiki_page_deleted_at"), "{plan}");
}

/// The claim sweep's inner select reads `wiki_write_created_at`.
#[tokio::test]
async fn the_claim_sweep_can_use_the_created_at_index() {
    let w = World::fresh("wiki_db_migration_claim_plan").await;
    let plan = plan_without_seqscan(&w.pool, yadgar_wiki_db::sweep::CLAIM_STATEMENT).await;
    assert!(plan.contains("wiki_write_created_at"), "{plan}");
}
