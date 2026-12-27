//! The create payload D9 fingerprints, field by field.

use super::create;
use crate::pb::yadgar::common::v1::Meta;
use crate::pb::yadgar::wiki::v1::WikiPage;

fn base() -> WikiPage {
    WikiPage {
        name: "runbook".into(),
        title: "Runbook".into(),
        content: "c1".into(),
        tags: vec!["T1".into(), "T2".into()],
        links: vec!["yadgar:a:1".into()],
        ..Default::default()
    }
}

fn with_meta(meta: Meta) -> WikiPage {
    WikiPage {
        meta: Some(meta),
        ..base()
    }
}

#[test]
fn each_covered_field_changes_the_payload() {
    let b = create(&base());
    let variants: Vec<(&str, WikiPage)> = vec![
        (
            "name",
            WikiPage {
                name: "other".into(),
                ..base()
            },
        ),
        (
            "title",
            WikiPage {
                title: "Other".into(),
                ..base()
            },
        ),
        (
            "content",
            WikiPage {
                content: "c2".into(),
                ..base()
            },
        ),
        (
            "category",
            WikiPage {
                category: "ops".into(),
                ..base()
            },
        ),
        (
            "tags reordered",
            WikiPage {
                tags: vec!["T2".into(), "T1".into()],
                ..base()
            },
        ),
        (
            "tags joined",
            WikiPage {
                tags: vec!["T1T2".into()],
                ..base()
            },
        ),
        (
            "links",
            WikiPage {
                links: vec![],
                ..base()
            },
        ),
        (
            "visibility",
            with_meta(Meta {
                visibility: 1,
                ..Default::default()
            }),
        ),
        (
            "team_id",
            with_meta(Meta {
                team_id: "t1".into(),
                ..Default::default()
            }),
        ),
    ];
    for (what, v) in variants {
        assert_ne!(create(&v), b, "{what}");
    }
}

#[test]
fn a_value_moved_between_neighbouring_fields_changes_the_payload() {
    // name "ab" + title "c" against name "a" + title "bc": the lengths tell
    // them apart.
    let one = WikiPage {
        name: "ab".into(),
        title: "c".into(),
        ..base()
    };
    let two = WikiPage {
        name: "a".into(),
        title: "bc".into(),
        ..base()
    };
    assert_ne!(create(&one), create(&two));
    // A tag moved into the links list.
    let tag = WikiPage {
        tags: vec!["x".into()],
        links: vec![],
        ..base()
    };
    let link = WikiPage {
        tags: vec![],
        links: vec!["x".into()],
        ..base()
    };
    assert_ne!(create(&tag), create(&link));
}

#[test]
fn ignored_meta_fields_and_absent_meta_do_not_change_the_payload() {
    let b = create(&base());
    let ignored = with_meta(Meta {
        id: "yadgar:wiki:x".into(),
        version: 9,
        created_at: Some(prost_types::Timestamp {
            seconds: 1,
            nanos: 0,
        }),
        updated_at: Some(prost_types::Timestamp {
            seconds: 2,
            nanos: 0,
        }),
        ..Default::default()
    });
    assert_eq!(create(&ignored), b);
    assert_eq!(create(&with_meta(Meta::default())), b);
}
