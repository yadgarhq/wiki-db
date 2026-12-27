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
