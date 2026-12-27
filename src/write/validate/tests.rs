//! ADR-1818's default, and the explicit-visibility refusal, without an engine.

use super::{caller_fingerprint, default_visibility, visibility};
use crate::pb::yadgar::common::v1::{Scope, ScopeProjectClass, Visibility};

fn scope(project: &str, class: i32) -> Scope {
    Scope {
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
