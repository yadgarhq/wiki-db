//! What D9's fingerprint is taken over for `CreateWikiPage` (plan,
//! Idempotency): name, title, content, category, tags (in order), links (in
//! order), meta.visibility and meta.team_id. `scope` and `idempotency` are
//! excluded, ignored `Meta` fields are excluded, and refused fields never
//! reach a claim. `meta.visibility` is the value AS SENT, before the default
//! resolves it: a retry under the same key replays the first answer even if
//! the project's class changed in between (`Scope.project_class`).
//!
//! **AN UNAMBIGUOUS ENCODING, NOT A CONCATENATION**, as memory-db's: every
//! field is written with a tag, every string with its length, and every list
//! with its count, so no two different payloads encode to the same bytes:
//! tags `["ab"]` and `["a", "b"]` differ.
//!
//! W4 adds the update and delete payloads beside this one.

use crate::pb::yadgar::wiki::v1::WikiPage;

pub fn create(page: &WikiPage) -> Vec<u8> {
    let mut out = Vec::new();
    let meta = page.meta.clone().unwrap_or_default();
    string(&mut out, 1, &page.name);
    string(&mut out, 2, &page.title);
    string(&mut out, 3, &page.content);
    string(&mut out, 4, &page.category);
    list(&mut out, 5, &page.tags);
    list(&mut out, 6, &page.links);
    out.push(7);
    out.extend_from_slice(&meta.visibility.to_le_bytes());
    string(&mut out, 8, &meta.team_id);
    out
}

fn list(out: &mut Vec<u8>, tag: u8, values: &[String]) {
    out.push(tag);
    out.extend_from_slice(&(values.len() as u64).to_le_bytes());
    for value in values {
        string(out, tag, value);
    }
}

fn string(out: &mut Vec<u8>, tag: u8, value: &str) {
    out.push(tag);
    out.extend_from_slice(&(value.len() as u64).to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

#[cfg(test)]
mod tests;
