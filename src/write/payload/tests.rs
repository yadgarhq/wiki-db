//! The create payload D9 fingerprints, field by field.

use super::{create, delete, update};
use crate::pb::yadgar::common::v1::Meta;
use crate::pb::yadgar::wiki::v1::WikiPage;
use crate::write::mask::Field;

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

#[test]
fn the_update_payload_covers_id_version_paths_and_masked_values_only() {
    let page = base();
    let b = update("p", 1, &[Field::Content], &page);
    assert_ne!(b, update("q", 1, &[Field::Content], &page), "id");
    assert_ne!(
        b,
        update("p", 2, &[Field::Content], &page),
        "expect_version"
    );
    assert_ne!(
        b,
        update("p", 1, &[Field::Content, Field::Title], &page),
        "another path"
    );
    let other = WikiPage {
        content: "c2".into(),
        ..base()
    };
    assert_ne!(b, update("p", 1, &[Field::Content], &other), "masked value");
    let unmasked = WikiPage {
        title: "Other".into(),
        ..base()
    };
    assert_eq!(
        b,
        update("p", 1, &[Field::Content], &unmasked),
        "an unmasked value is not covered"
    );
}

#[test]
fn the_update_payload_tells_a_split_list_apart() {
    let one = WikiPage {
        tags: vec!["ab".into()],
        ..base()
    };
    let two = WikiPage {
        tags: vec!["a".into(), "b".into()],
        ..base()
    };
    assert_ne!(
        update("p", 1, &[Field::Tags], &one),
        update("p", 1, &[Field::Tags], &two)
    );
}

#[test]
fn the_delete_payload_covers_id_and_version() {
    assert_ne!(delete("p", 1), delete("q", 1));
    assert_ne!(delete("p", 1), delete("p", 2));
    assert_eq!(delete("p", 1), delete("p", 1));
}
