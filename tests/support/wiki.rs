//! The W3 fixtures: scopes, requests, and direct reads of the tables.
//!
//! Scope `S1` is user `u1`, project `P_A`, teams `["t1"]`, project class ORG,
//! with `owner_reads_own_record` stated ON at the organisation (task-db's
//! `tests/support/mod.rs:60` fixture). Project ids are opaque URNs
//! (ADR-1781): nothing in wiki-db reads their shape, so neither do these.
//! `T1`, `T2` and `T3` are tag ids: wiki-db stores ids, never names
//! (ADR-1796).

use std::collections::HashMap;

use tonic::{Request, Status};
use yadgar_wiki_db::pb::yadgar::common::v1::{
    Idempotency, InheritedSetting, Meta, Scope, ScopeProjectClass, SettingValue, Visibility,
};
use yadgar_wiki_db::pb::yadgar::tag::v1::TagIdSet;
use yadgar_wiki_db::pb::yadgar::wiki::v1::wiki_db_service_server::WikiDbService as _;
use yadgar_wiki_db::pb::yadgar::wiki::v1::*;

use super::World;

pub const U1: &str = "u1";
pub const U2: &str = "u2";
/// The project the plan calls `acme/a`, as the URN the gateway resolves it to.
pub const P_A: &str = "yadgar:project:0192f3c1-8a4e-7c2d-9b11-00000000000a";
/// `acme/b`.
pub const P_B: &str = "yadgar:project:0192f3c1-8a4e-7c2d-9b11-00000000000b";
/// `acme`, the parent name of `acme/a`: a different project, a different URN.
pub const P_ACME: &str = "yadgar:project:0192f3c1-8a4e-7c2d-9b11-0000000000ac";
pub const T1: &str = "yadgar:tag:0192f3c1-8a4e-7c2d-9b11-5f0e7a3d84c6";
pub const T2: &str = "yadgar:tag:0192f3c1-8a4e-7c2d-9b11-5f0e7a3d84c7";
pub const T3: &str = "yadgar:tag:0192f3c1-8a4e-7c2d-9b11-5f0e7a3d84c8";
pub const ID_RE: &str = "^yadgar:wiki:[0-9a-f-]{36}$";

/// ADR-0522's setting, stated ON at the organisation and locked.
pub fn setting_on() -> Option<InheritedSetting> {
    Some(InheritedSetting {
        org_value: SettingValue::On as i32,
        org_locked: true,
        team_override: HashMap::new(),
    })
}

/// A scope with the setting stated ON.
pub fn scope(user: &str, project: &str, class: ScopeProjectClass) -> Scope {
    Scope {
        user_id: user.into(),
        project_id: project.into(),
        team_ids: vec!["t1".into()],
        request_id: "r".into(),
        owner_reads_own_record: setting_on(),
        project_class: class as i32,
        ..Default::default()
    }
}

/// `S1`.
pub fn s1() -> Scope {
    scope(U1, P_A, ScopeProjectClass::Org)
}

/// `u2` in `P_A`, sharing no team with `u1`.
pub fn u2_in(project: &str) -> Scope {
    let mut s = scope(U2, project, ScopeProjectClass::Org);
    s.team_ids = vec!["t2".into()];
    s
}

/// The page of the first criterion: name `runbook`, title `Runbook`, content
/// `c1`, tags `[T1, T2]`, no `meta`.
pub fn runbook() -> WikiPage {
    WikiPage {
        name: "runbook".into(),
        title: "Runbook".into(),
        content: "c1".into(),
        tags: vec![T1.into(), T2.into()],
        ..Default::default()
    }
}

/// `page` with only `meta.visibility` and `meta.team_id` set.
pub fn with_visibility(page: WikiPage, visibility: Visibility, team: &str) -> WikiPage {
    WikiPage {
        meta: Some(Meta {
            visibility: visibility as i32,
            team_id: team.into(),
            ..Default::default()
        }),
        ..page
    }
}

/// A fresh key each call, unless the test states one.
pub fn fresh_key() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("k-{nanos}-{}", N.fetch_add(1, Ordering::Relaxed))
}

/// One `TagIdSet` per argument.
pub fn sets(sets: &[&[&str]]) -> Vec<TagIdSet> {
    sets.iter()
        .map(|ids| TagIdSet {
            ids: ids.iter().map(|id| (*id).to_string()).collect(),
        })
        .collect()
}

impl World {
    pub async fn create_keyed(
        &self,
        scope: &Scope,
        page: WikiPage,
        key: &str,
    ) -> Result<CreateWikiPageResponse, Status> {
        self.db
            .create_wiki_page(Request::new(CreateWikiPageRequest {
                idempotency: Some(Idempotency { key: key.into() }),
                scope: Some(scope.clone()),
                page: Some(page),
            }))
            .await
            .map(|r| r.into_inner())
    }

    pub async fn create(
        &self,
        scope: &Scope,
        page: WikiPage,
    ) -> Result<CreateWikiPageResponse, Status> {
        self.create_keyed(scope, page, &fresh_key()).await
    }

    /// Create and return the id, panicking on a refusal.
    pub async fn created(&self, scope: &Scope, page: WikiPage) -> String {
        self.create(scope, page)
            .await
            .expect("create")
            .meta
            .expect("meta")
            .id
    }

    pub async fn get(&self, scope: &Scope, id: &str) -> Result<WikiPage, Status> {
        self.db
            .get_wiki_page(Request::new(GetWikiPageRequest {
                scope: Some(scope.clone()),
                id: id.into(),
            }))
            .await
            .map(|r| r.into_inner().page.expect("page"))
    }

    pub async fn batch(&self, scope: &Scope, ids: &[String]) -> Result<Vec<WikiPage>, Status> {
        self.db
            .batch_get_wiki_pages(Request::new(BatchGetWikiPagesRequest {
                scope: Some(scope.clone()),
                ids: ids.to_vec(),
            }))
            .await
            .map(|r| r.into_inner().pages)
    }

    pub async fn list(
        &self,
        scope: &Scope,
        page_size: i32,
        page_token: &str,
    ) -> Result<ListWikiPagesResponse, Status> {
        self.list_with(
            scope,
            ListWikiPagesRequest {
                page_size,
                page_token: page_token.into(),
                ..Default::default()
            },
        )
        .await
    }

    /// `ListWikiPages` with `req`, its scope replaced by `scope`.
    pub async fn list_with(
        &self,
        scope: &Scope,
        req: ListWikiPagesRequest,
    ) -> Result<ListWikiPagesResponse, Status> {
        self.db
            .list_wiki_pages(Request::new(ListWikiPagesRequest {
                scope: Some(scope.clone()),
                ..req
            }))
            .await
            .map(|r| r.into_inner())
    }

    /// Rows in `wiki_page`, whatever their state.
    pub async fn rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM wiki_page")
            .fetch_one(&self.pool)
            .await
            .expect("count")
    }

    /// The stored visibility of `id`, read past every predicate.
    pub async fn stored_visibility(&self, id: &str) -> i16 {
        sqlx::query_scalar("SELECT visibility FROM wiki_page WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .expect("visibility")
    }

    /// Run `UPDATE wiki_page SET <set> WHERE id = $1` past the service, for
    /// the states no W3 RPC writes (a deleted row, a value 9).
    pub async fn set(&self, id: &str, set: &'static str) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE wiki_page SET {set} WHERE id = $1"
        )))
        .bind(id)
        .execute(&self.pool)
        .await
        .expect("update");
    }

    /// Insert `n` live PRIVATE pages of `U1` in `P_A` past the service, named
    /// with ids that sort in insertion order.
    pub async fn seed(&self, n: i32) {
        sqlx::query(
            "INSERT INTO wiki_page (id, version, project_id, owner_user_id, visibility,
                                   created_by, updated_by, created_at, updated_at, title,
                                   content, content_bytes)
             SELECT 'yadgar:wiki:' || lpad(g::text, 36, '0'), 1, $1, $2, 1, $2, $2, now(),
                    now(), 't', 'c', 1
             FROM generate_series(1, $3) g",
        )
        .bind(P_A)
        .bind(U1)
        .bind(n)
        .execute(&self.pool)
        .await
        .expect("seed");
    }
}

/// `^yadgar:wiki:[0-9a-f-]{36}$`, without a regex crate.
pub fn assert_wiki_id(id: &str) {
    let rest = id
        .strip_prefix("yadgar:wiki:")
        .unwrap_or_else(|| panic!("{id} does not match {ID_RE}"));
    assert!(
        rest.len() == 36
            && rest
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-'),
        "{id} does not match {ID_RE}"
    );
}

// ── W4: update, delete, history and LookupWrite ─────────────────────────────

/// A page with only `content` set, for an update masked `["content"]`.
pub fn content(text: &str) -> WikiPage {
    WikiPage {
        content: text.into(),
        ..Default::default()
    }
}

/// A 32-byte caller fingerprint filled with `byte`.
pub fn fingerprint(byte: u8) -> Vec<u8> {
    vec![byte; 32]
}

/// `UpdateWikiPage` as the caller states it, every field named.
pub struct Update<'a> {
    pub scope: &'a Scope,
    pub id: &'a str,
    pub expect_version: u64,
    pub page: WikiPage,
    pub paths: &'a [&'a str],
    pub key: &'a str,
    pub caller: Vec<u8>,
}

impl World {
    pub async fn update_with(&self, u: Update<'_>) -> Result<UpdateWikiPageResponse, Status> {
        self.db
            .update_wiki_page(Request::new(UpdateWikiPageRequest {
                idempotency: Some(Idempotency { key: u.key.into() }),
                scope: Some(u.scope.clone()),
                id: u.id.into(),
                expect_version: u.expect_version,
                page: Some(u.page),
                update_mask: Some(prost_types::FieldMask {
                    paths: u.paths.iter().map(|p| (*p).to_string()).collect(),
                }),
                caller_fingerprint: u.caller,
            }))
            .await
            .map(|r| r.into_inner())
    }

    /// `UpdateWikiPage` with a fresh key and no caller fingerprint.
    pub async fn update(
        &self,
        scope: &Scope,
        id: &str,
        expect_version: u64,
        page: WikiPage,
        paths: &[&str],
    ) -> Result<UpdateWikiPageResponse, Status> {
        self.update_with(Update {
            scope,
            id,
            expect_version,
            page,
            paths,
            key: &fresh_key(),
            caller: Vec::new(),
        })
        .await
    }

    /// Update `content` to `text` at `expect_version`, panicking on a refusal.
    pub async fn edited(&self, scope: &Scope, id: &str, expect_version: u64, text: &str) {
        self.update(scope, id, expect_version, content(text), &["content"])
            .await
            .expect("update");
    }

    pub async fn delete_with(
        &self,
        scope: &Scope,
        id: &str,
        expect_version: u64,
        key: &str,
        caller: Vec<u8>,
    ) -> Result<DeleteWikiPageResponse, Status> {
        self.db
            .delete_wiki_page(Request::new(DeleteWikiPageRequest {
                idempotency: Some(Idempotency { key: key.into() }),
                scope: Some(scope.clone()),
                id: id.into(),
                expect_version,
                caller_fingerprint: caller,
            }))
            .await
            .map(|r| r.into_inner())
    }

    pub async fn delete(
        &self,
        scope: &Scope,
        id: &str,
        expect_version: u64,
    ) -> Result<DeleteWikiPageResponse, Status> {
        self.delete_with(scope, id, expect_version, &fresh_key(), Vec::new())
            .await
    }

    pub async fn versions(
        &self,
        scope: &Scope,
        id: &str,
        page_size: i32,
        page_token: &str,
    ) -> Result<ListWikiPageVersionsResponse, Status> {
        self.db
            .list_wiki_page_versions(Request::new(ListWikiPageVersionsRequest {
                scope: Some(scope.clone()),
                id: id.into(),
                page_size,
                page_token: page_token.into(),
            }))
            .await
            .map(|r| r.into_inner())
    }

    pub async fn get_version(
        &self,
        scope: &Scope,
        id: &str,
        version: u64,
    ) -> Result<WikiPage, Status> {
        self.db
            .get_wiki_page_version(Request::new(GetWikiPageVersionRequest {
                scope: Some(scope.clone()),
                id: id.into(),
                version,
            }))
            .await
            .map(|r| r.into_inner().page.expect("page"))
    }

    pub async fn lookup(
        &self,
        scope: &Scope,
        key: &str,
        rpc: WriteRpc,
        caller: Vec<u8>,
    ) -> Result<LookupWriteResponse, Status> {
        self.db
            .lookup_write(Request::new(LookupWriteRequest {
                scope: Some(scope.clone()),
                idempotency: Some(Idempotency { key: key.into() }),
                rpc: rpc as i32,
                caller_fingerprint: caller,
            }))
            .await
            .map(|r| r.into_inner())
    }

    /// The version rows of `id`, as `(version, content)`, oldest first, read
    /// past every predicate.
    pub async fn version_rows(&self, id: &str) -> Vec<(i64, String)> {
        sqlx::query_as(
            "SELECT version, content FROM wiki_page_version WHERE page_id = $1 ORDER BY version",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .expect("version rows")
    }

    /// Every row in `wiki_page_version`, whatever page it belongs to.
    pub async fn all_version_rows(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM wiki_page_version")
            .fetch_one(&self.pool)
            .await
            .expect("count")
    }

    /// The stored `version` and `deleted_at IS NOT NULL` of `id`.
    pub async fn stored_state(&self, id: &str) -> (i64, bool) {
        sqlx::query_as("SELECT version, deleted_at IS NOT NULL FROM wiki_page WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .expect("state")
    }

    /// Schema 2's rule (ADR-1668): the version row at the page's current
    /// version holds exactly the page row's content columns.
    pub async fn assert_head_row_equals_page(&self, id: &str) {
        let same: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM wiki_page p JOIN wiki_page_version v
                 ON v.page_id = p.id AND v.version = p.version
               WHERE p.id = $1
                 AND v.name = p.name AND v.title = p.title AND v.content = p.content
                 AND v.content_bytes = p.content_bytes AND v.category = p.category
                 AND v.tags = p.tags AND v.links = p.links AND v.updated_by = p.updated_by
                 AND v.created_at = p.updated_at)",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .expect("head row");
        assert!(
            same,
            "{id}: the version row at the current version must equal the page row"
        );
    }
}

// ── W9: chunks, search and section reads ────────────────────────────────────

impl World {
    pub async fn section(
        &self,
        scope: &Scope,
        id: &str,
        anchor: &str,
    ) -> Result<GetWikiPageSectionResponse, Status> {
        self.db
            .get_wiki_page_section(Request::new(GetWikiPageSectionRequest {
                scope: Some(scope.clone()),
                id: id.into(),
                anchor: anchor.into(),
            }))
            .await
            .map(|r| r.into_inner())
    }
}

/// A page titled `title` with `content`, no tags and no `meta`: the create
/// picks its visibility (PROJECT under `S1`'s ORG class with a project). A
/// test that needs PRIVATE says so with [`with_visibility`].
pub fn page(title: &str, content: &str) -> WikiPage {
    WikiPage {
        title: title.into(),
        content: content.into(),
        ..Default::default()
    }
}

impl World {
    pub async fn search_with(
        &self,
        scope: &Scope,
        req: SearchWikiPagesRequest,
    ) -> Result<SearchWikiPagesResponse, Status> {
        self.db
            .search_wiki_pages(Request::new(SearchWikiPagesRequest {
                scope: Some(scope.clone()),
                ..req
            }))
            .await
            .map(|r| r.into_inner())
    }

    /// `query_text` with `limit`, and no filter.
    pub async fn search(
        &self,
        scope: &Scope,
        query_text: &str,
        limit: i32,
    ) -> Result<SearchWikiPagesResponse, Status> {
        self.search_with(
            scope,
            SearchWikiPagesRequest {
                query_text: query_text.into(),
                limit,
                ..Default::default()
            },
        )
        .await
    }

    /// The ids of `query_text`'s hits with `limit 10`, panicking on a refusal.
    pub async fn found(&self, scope: &Scope, query_text: &str) -> Vec<String> {
        self.search(scope, query_text, 10)
            .await
            .expect("search")
            .hits
            .into_iter()
            .map(|h| h.id)
            .collect()
    }
}
