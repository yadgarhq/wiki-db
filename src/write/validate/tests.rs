//! ADR-1818's default, and the explicit-visibility refusal, without an engine.

use super::{caller_fingerprint, create, default_visibility, scope_widths, visibility};
use crate::pb::yadgar::common::v1::{Meta, Scope, ScopeProjectClass, Visibility};
use crate::pb::yadgar::wiki::v1::WikiPage;

fn scope(project: &str, class: i32) -> Scope {
    Scope {
        user_id: "yadgar:user:u".into(),
        project_id: project.into(),
        project_class: class,
        ..Default::default()
    }
}

#[test]
fn the_default_is_project_only_for_an_org_class_with_a_project() {
    let org = ScopeProjectClass::Org as i32;
    let owned = ScopeProjectClass::Owned as i32;
    let unspecified = ScopeProjectClass::Unspecified as i32;
    let cases = [
        (scope("p", org), Visibility::Project),
        (scope("", org), Visibility::Private),
        (scope("p", owned), Visibility::Private),
        (scope("p", unspecified), Visibility::Private),
        (scope("p", 99), Visibility::Private),
        (scope("p", -1), Visibility::Private),
    ];
    for (s, want) in cases {
        assert_eq!(default_visibility(&s), want, "{s:?}");
    }
}

#[test]
fn an_explicit_visibility_is_kept_whatever_the_class() {
    let s = scope("p", ScopeProjectClass::Owned as i32);
    for v in [
        Visibility::Private,
        Visibility::Team,
        Visibility::Org,
        Visibility::Project,
    ] {
        assert_eq!(visibility(&s, v as i32).ok(), Some(v));
    }
    assert_eq!(
        visibility(&s, 0).ok(),
        Some(Visibility::Private),
        "unset resolves by the class"
    );
}

#[test]
fn an_explicit_number_outside_the_enum_is_refused() {
    let s = scope("p", ScopeProjectClass::Org as i32);
    for n in [5, 9, -1] {
        assert_eq!(
            visibility(&s, n).unwrap_err().code(),
            tonic::Code::InvalidArgument,
            "{n}"
        );
    }
}

#[test]
fn an_explicit_project_is_stored_with_or_without_a_project() {
    for project in ["", "p"] {
        let s = scope(project, ScopeProjectClass::Unspecified as i32);
        assert_eq!(
            visibility(&s, Visibility::Project as i32).ok(),
            Some(Visibility::Project),
            "{project:?}"
        );
    }
}

#[test]
fn a_caller_fingerprint_is_empty_or_32_bytes() {
    assert_eq!(caller_fingerprint(&[]).ok(), Some(None));
    assert_eq!(caller_fingerprint(&[7; 32]).ok(), Some(Some([7; 32])));
    for len in [1, 31, 33] {
        let err = caller_fingerprint(&vec![7; len]).unwrap_err();
        assert_eq!(err.code(), tonic::Code::InvalidArgument, "{len}");
        assert!(err.message().contains("caller_fingerprint"), "{len}");
    }
}

fn bounded(f: impl FnOnce(&mut Scope)) -> Scope {
    let mut s = scope("p", ScopeProjectClass::Owned as i32);
    f(&mut s);
    s
}

#[test]
fn scope_fields_at_their_bounds_are_accepted() {
    let s = bounded(|s| {
        s.team_ids = vec!["t".repeat(96); 256];
        s.request_id = "r".repeat(128);
        s.instance_id = "i".repeat(128);
        s.project_id = "p".repeat(255);
        s.project_ids = vec![format!("yadgar:project:{}", "p".repeat(240)); 3];
    });
    assert!(scope_widths(&s).is_ok());
}

#[test]
fn each_scope_field_one_past_its_bound_is_refused_naming_the_field() {
    let cases: [(&str, Scope); 6] = [
        (
            "scope.team_ids",
            bounded(|s| s.team_ids = vec!["t".into(); 257]),
        ),
        (
            "scope.team_ids",
            bounded(|s| s.team_ids = vec!["t".repeat(97)]),
        ),
        (
            "scope.request_id",
            bounded(|s| s.request_id = "r".repeat(129)),
        ),
        (
            "scope.instance_id",
            bounded(|s| s.instance_id = "i".repeat(129)),
        ),
        (
            "scope.project_ids",
            bounded(|s| s.project_ids = vec![format!("yadgar:project:{}", "p".repeat(241))]),
        ),
        // Code points, not bytes: 64 two-byte characters fit, 65 do not.
        (
            "scope.team_ids",
            bounded(|s| s.team_ids = vec!["é".repeat(97)]),
        ),
    ];
    for (field, s) in cases {
        let status = scope_widths(&s).expect_err(field);
        assert_eq!(status.code(), tonic::Code::InvalidArgument, "{field}");
        assert!(status.message().contains(field), "{field}: {status:?}");
    }
    assert!(scope_widths(&bounded(|s| s.team_ids = vec!["é".repeat(96)])).is_ok());
}

#[test]
fn the_longest_real_shape_team_id_is_accepted() {
    // "yadgar:team:" (12) plus the 63-character name iam-db allows: 75.
    let id = format!("yadgar:team:{}", "a".repeat(63));
    assert_eq!(id.chars().count(), 75);
    assert!(scope_widths(&bounded(|s| s.team_ids = vec![id])).is_ok());
}

/// A TEAM page for `team`, the caller being in that team.
fn team_create(team: &str) -> Result<super::Insert, tonic::Status> {
    let s = bounded(|s| s.team_ids = vec![team.to_string()]);
    let page = WikiPage {
        title: "t".into(),
        content: "c".into(),
        meta: Some(Meta {
            visibility: Visibility::Team as i32,
            team_id: team.into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    create(&s, &page)
}

/// yaadgaar #1523: `page.meta.team_id` takes every id `scope.team_ids` takes,
/// 96 code points, so the 75-code-point id of a 63-character team name is
/// accepted. The bound was 64, the old column width.
#[test]
fn a_team_page_takes_a_team_id_up_to_the_scope_bound() {
    let real = format!("yadgar:team:{}", "a".repeat(63));
    assert_eq!(real.chars().count(), 75);
    let widest = "é".repeat(96);
    for team in [real, widest] {
        let insert = team_create(&team).unwrap_or_else(|e| panic!("{team}: {e:?}"));
        assert_eq!(insert.team_id, team);
        assert_eq!(insert.visibility, Visibility::Team);
    }
    let status = team_create(&"é".repeat(97)).err().expect("97 code points");
    assert_eq!(status.code(), tonic::Code::InvalidArgument);
    assert!(
        status.message().contains("team_id"),
        "the refusal names a team_id field: {status:?}"
    );
}
