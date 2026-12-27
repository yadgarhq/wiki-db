//! The columns an `UpdateWikiPage` may write, and how an `update_mask` names
//! them. Ported from memory-db's `src/write/mask.rs`.
//!
//! **A MASK IS A SET.** The paths are sorted and de-duplicated here, once, so
//! the statement, the payload and the refusal all see one order: a retry
//! whose paths arrive in another order is the same write and replays (plan,
//! Idempotency: "the mask paths sorted").
//!
//! **ONLY MASKED VALUES ARE READ.** An unmasked field is ignored whatever it
//! holds, so it is neither checked nor fingerprinted: a value nobody asked to
//! write cannot refuse a write.
//!
//! Nothing here touches the engine. Every refusal is `INVALID_ARGUMENT`
//! naming the field, before a connection is taken. The bounds are the ones
//! `CreateWikiPage` applies ([`crate::bounds`]).

use prost_types::FieldMask;
use tonic::Status;

use crate::bounds;
use crate::pb::yadgar::wiki::v1::WikiPage;

/// A path `UpdateWikiPage` may write. The order of the variants is the sorted
/// order of their names, which a test pins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Category,
    Content,
    Links,
    Name,
    Tags,
    Title,
}

impl Field {
    /// Every allowed path (`UpdateWikiPageRequest.update_mask`).
    /// `meta.visibility`, `meta.team_id`, `patch` and every other path are not
    /// here, so they are refused.
    pub const ALL: [Field; 6] = [
        Field::Category,
        Field::Content,
        Field::Links,
        Field::Name,
        Field::Tags,
        Field::Title,
    ];

    /// The mask path, which is also the column name.
    pub fn path(self) -> &'static str {
        match self {
            Field::Category => "category",
            Field::Content => "content",
            Field::Links => "links",
            Field::Name => "name",
            Field::Tags => "tags",
            Field::Title => "title",
        }
    }

    fn named(path: &str) -> Option<Field> {
        Field::ALL.into_iter().find(|f| f.path() == path)
    }
}

/// Check `mask` against `page` and return its fields, sorted and distinct.
pub fn of(mask: Option<&FieldMask>, page: &WikiPage) -> Result<Vec<Field>, Status> {
    let paths = mask.map(|m| m.paths.as_slice()).unwrap_or_default();
    if paths.is_empty() {
        return Err(Status::invalid_argument(
            "update_mask is empty; name at least one field to write",
        ));
    }
    let mut fields = paths
        .iter()
        .map(|path| {
            Field::named(path).ok_or_else(|| {
                Status::invalid_argument(format!(
                    "update_mask path {path:?} is not one UpdateWikiPage writes; the allowed \
                     paths are {}",
                    Field::ALL.map(Field::path).join(", ")
                ))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    fields.sort();
    fields.dedup();
    for field in &fields {
        value(*field, page)?;
    }
    Ok(fields)
}

/// The bound `CreateWikiPage` applies, on one masked value.
fn value(field: Field, page: &WikiPage) -> Result<(), Status> {
    match field {
        Field::Category => bounds::category(&page.category),
        Field::Content => bounds::content(&page.content),
        Field::Links => bounds::links(&page.links),
        Field::Name => bounds::name(&page.name),
        Field::Tags => bounds::tags(&page.tags),
        Field::Title => bounds::title(&page.title),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(paths: &[&str]) -> FieldMask {
        FieldMask {
            paths: paths.iter().map(|p| (*p).to_string()).collect(),
        }
    }

    fn page() -> WikiPage {
        WikiPage {
            title: "T".into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_variants_are_in_the_sorted_order_of_their_paths() {
        let mut paths = Field::ALL.map(Field::path);
        paths.sort_unstable();
        assert_eq!(paths, Field::ALL.map(Field::path));
    }

    #[test]
    fn a_mask_is_sorted_and_deduplicated() {
        let got = of(Some(&mask(&["title", "content", "title"])), &page()).expect("mask");
        assert_eq!(got, vec![Field::Content, Field::Title]);
    }

    #[test]
    fn an_empty_absent_or_unknown_mask_is_refused() {
        for m in [None, Some(mask(&[])), Some(mask(&["meta.visibility"]))] {
            let err = of(m.as_ref(), &page()).unwrap_err();
            assert_eq!(err.code(), tonic::Code::InvalidArgument, "{m:?}");
        }
        let err = of(Some(&mask(&["patch"])), &page()).unwrap_err();
        assert!(err.message().contains("patch"), "{err:?}");
    }

    #[test]
    fn only_masked_values_are_checked() {
        let blank = WikiPage::default();
        assert!(of(Some(&mask(&["content"])), &blank).is_ok());
        assert!(of(Some(&mask(&["title"])), &blank).is_err());
    }
}
