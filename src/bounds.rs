//! The page field bounds `wiki.proto` states on `WikiPage` (ADR-1621), checked
//! before any connection is taken. `CreateWikiPage` runs them now; W4's
//! `UpdateWikiPage` runs them on each masked field.
//!
//! **NOTHING HERE TOUCHES THE ENGINE.** A value the columns cannot hold would
//! otherwise reach a statement, and the engine's refusal (a `VARCHAR` width, a
//! NUL byte) surfaces as `INTERNAL`. Each refusal here is `INVALID_ARGUMENT`
//! naming the field.
//!
//! **UNITS.** `content` is counted in UTF-8 bytes (ADR-1679). `title`, `name`
//! and `category` in code points, which is what PostgreSQL's `varchar(n)`
//! counts on a UTF-8 database. A link in bytes (WQ8).

use tonic::Status;

use crate::pb::yadgar::wiki::v1::WikiPage;
use crate::sql::no_nul;

/// `content`, in UTF-8 bytes (ADR-1679).
pub const MAX_CONTENT_BYTES: usize = 1_048_576; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// `title`, in code points; at least one.
pub const MAX_TITLE: usize = 256; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// `name`, in code points; may be empty.
pub const MAX_NAME: usize = 255; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// `category`, in code points.
pub const MAX_CATEGORY: usize = 64; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// Entries in `tags`.
pub const MAX_TAGS: usize = 32; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// Entries in `links` (ADR-1673).
pub const MAX_LINKS: usize = 100; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.
/// One link, in bytes (WQ8).
pub const MAX_LINK_BYTES: usize = 160; // ADR-0569-EXCEPTION(CB): contract bound in wiki.proto.

/// Every bound on the content fields of `page`.
pub fn page(page: &WikiPage) -> Result<(), Status> {
    content(&page.content)?;
    title(&page.title)?;
    name(&page.name)?;
    category(&page.category)?;
    tags(&page.tags)?;
    links(&page.links)
}

pub fn content(value: &str) -> Result<(), Status> {
    no_nul("page.content", value)?;
    if value.len() > MAX_CONTENT_BYTES {
        return Err(Status::invalid_argument(format!(
            "page.content is {} bytes; at most {MAX_CONTENT_BYTES} are allowed",
            value.len()
        )));
    }
    Ok(())
}

pub fn title(value: &str) -> Result<(), Status> {
    no_nul("page.title", value)?;
    if value.is_empty() {
        return Err(Status::invalid_argument(
            "page.title is empty; it must be 1 to 256 code points",
        ));
    }
    width("page.title", value, MAX_TITLE)
}

pub fn name(value: &str) -> Result<(), Status> {
    no_nul("page.name", value)?;
    width("page.name", value, MAX_NAME)
}

pub fn category(value: &str) -> Result<(), Status> {
    no_nul("page.category", value)?;
    width("page.category", value, MAX_CATEGORY)
}

pub fn tags(values: &[String]) -> Result<(), Status> {
    if values.len() > MAX_TAGS {
        return Err(Status::invalid_argument(format!(
            "page.tags holds {} entries; at most {MAX_TAGS} are allowed",
            values.len()
        )));
    }
    values.iter().try_for_each(|t| no_nul("page.tags", t))
}

pub fn links(values: &[String]) -> Result<(), Status> {
    if values.len() > MAX_LINKS {
        return Err(Status::invalid_argument(format!(
            "page.links holds {} entries; at most {MAX_LINKS} are allowed",
            values.len()
        )));
    }
    for link in values {
        no_nul("page.links", link)?;
        if link.len() > MAX_LINK_BYTES {
            return Err(Status::invalid_argument(format!(
                "page.links has an entry of {} bytes; at most {MAX_LINK_BYTES} are allowed",
                link.len()
            )));
        }
        if !is_urn(link) {
            return Err(Status::invalid_argument(format!(
                "page.links entry {link:?} does not match ^yadgar:[a-z-]+:.+$"
            )));
        }
    }
    Ok(())
}

/// `^yadgar:[a-z-]+:.+$`, without a regex crate. `.` matches any character
/// but a line feed, as it does in the regex dialects the estate runs (Rust's
/// `regex`, RE2), so a link with a line feed after the kind is refused.
fn is_urn(link: &str) -> bool {
    let Some(rest) = link.strip_prefix("yadgar:") else {
        return false;
    };
    // `[a-z-]+` holds no `:`, so the first `:` ends the kind.
    let Some((kind, id)) = rest.split_once(':') else {
        return false;
    };
    !kind.is_empty()
        && kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
        && !id.is_empty()
        && !id.contains('\n')
}

/// A `VARCHAR(n)` column's width, in characters as PostgreSQL counts them.
pub fn width(field: &str, value: &str, max: usize) -> Result<(), Status> {
    let n = value.chars().count();
    if n > max {
        return Err(Status::invalid_argument(format!(
            "{field} is {n} code points; at most {max} are allowed"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_urn;

    #[test]
    fn the_urn_pattern() {
        for ok in [
            "yadgar:task:0190-x",
            "yadgar:a:1",
            "yadgar:task-db:x:y",
            "yadgar:t: ",
            "yadgar:t:ü",
        ] {
            assert!(is_urn(ok), "{ok}");
        }
        for bad in [
            "runbook",
            "yadgar:",
            "yadgar:task",
            "yadgar:task:",
            "yadgar::x",
            "yadgar:Task:x",
            "yadgar:task_x:y",
            "yadgar:tåsk:y",
            "Yadgar:task:x",
            " yadgar:task:x",
            "yadgar:task:a\nb",
        ] {
            assert!(!is_urn(bad), "{bad:?}");
        }
    }
}
