//! The splitter (plan, Design "Chunks and search"; ADR-1679): a pure function
//! of a page's `content`.
//!
//! ADR-1679: "Content is split on headings, then recursively to about 1 KiB,
//! with no overlap." The rules, in the plan's order:
//!
//! 1. A section starts at each ATX heading line outside a fenced code block:
//!    `#` to `######` at the start of a line, followed by a space. Text before
//!    the first heading is a section with an empty heading path.
//! 2. A section's heading path is the list of enclosing heading texts, outer
//!    first, its own last. Its anchor is the GitHub-style slug of its own
//!    heading text: lowercase; characters other than letters, digits, spaces,
//!    `-` and `_` removed; spaces as `-`. A repeated slug gets `-1`, `-2` and
//!    so on, in page order. The section before the first heading has the
//!    anchor `""`.
//! 3. A section over [`MAX_CHUNK_BYTES`] is cut at blank lines, then at line
//!    ends, then at a UTF-8 character boundary, into pieces of at most
//!    [`MAX_CHUNK_BYTES`], packed greedily in order. Pieces never overlap.
//! 4. The chunk texts, in ordinal order, concatenate to `content` byte for
//!    byte.
//!
//! **WHAT THE PLAN LEAVES OPEN, DECIDED HERE (ADR-1804, the narrowest
//! reading):**
//!
//! - A fence is CommonMark's: a line indented at most three spaces that opens
//!   with three or more backticks or tildes. A backtick fence's info string
//!   holds no backtick. It closes at a line of the same character, at least as
//!   long, indented at most three spaces, with nothing after it but
//!   whitespace. An unclosed fence runs to the end of the content.
//! - A heading's text is the rest of its line, trimmed of whitespace. A
//!   closing run of `#` is kept as text: the plan names no such rule.
//! - The anchor `""` belongs to the text before the first heading, always. A
//!   heading whose slug is empty (`# !!!`) is a repeat of `""` and gets `-1`,
//!   `-2` and so on. An anchor never repeats in one page: a numbered slug that
//!   another heading already took is skipped, so every section is reachable by
//!   its anchor.
//! - Empty content is ONE chunk, with empty text, the anchor `""` and no
//!   heading path, so every page has at least one chunk row: a title-only
//!   match finds it, and the backfill never sees it as unchunked.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// The largest chunk, in UTF-8 bytes (ADR-1679: "about 1 KiB").
pub const MAX_CHUNK_BYTES: usize = 1024; // ADR-0569-EXCEPTION(CC): ruled by ADR-1679, not a tunable.

/// The deepest ATX heading: `######`.
const MAX_HEADING_LEVEL: usize = 6; // ADR-0569-EXCEPTION(CC): CommonMark's ATX heading levels, not a tunable.

/// One section: from its heading line to the next heading of ANY level (the
/// chunks' range), and to the next heading of the same or a higher level
/// (`GetWikiPageSection`'s range).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// 1 to 6; 0 for the text before the first heading.
    pub heading_level: u8,
    /// The enclosing heading texts, outer first, this section's own last.
    /// Empty before the first heading.
    pub heading_path: Vec<String>,
    /// The unique anchor; `""` before the first heading.
    pub anchor: String,
    /// Up to the next heading of any level.
    pub own: Range<usize>,
    /// Up to the next heading of the same or a higher level.
    pub whole: Range<usize>,
}

/// One chunk of the content, at most [`MAX_CHUNK_BYTES`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk<'a> {
    /// From 0, in content order.
    pub ordinal: u32,
    pub heading_level: u8,
    pub heading_path: Vec<String>,
    pub anchor: String,
    pub text: &'a str,
}

/// Every section of `content`, in page order. The text before the first
/// heading is a section only when it is not empty.
pub fn sections(content: &str) -> Vec<Section> {
    let headings = headings(content);
    let mut out = Vec::with_capacity(headings.len() + 1);
    let first = headings.first().map_or(content.len(), |h| h.start);
    if first > 0 {
        out.push(Section {
            heading_level: 0,
            heading_path: Vec::new(),
            anchor: String::new(),
            own: 0..first,
            whole: 0..first,
        });
    }
    let mut anchors = Anchors::default();
    let mut path: Vec<(u8, String)> = Vec::new();
    for (i, h) in headings.iter().enumerate() {
        while path.last().is_some_and(|(level, _)| *level >= h.level) {
            path.pop();
        }
        path.push((h.level, h.text.clone()));
        let next = headings.get(i + 1).map_or(content.len(), |n| n.start);
        let end = headings[i + 1..]
            .iter()
            .find(|n| n.level <= h.level)
            .map_or(content.len(), |n| n.start);
        out.push(Section {
            heading_level: h.level,
            heading_path: path.iter().map(|(_, t)| t.clone()).collect(),
            anchor: anchors.take(&slug(&h.text)),
            own: h.start..next,
            whole: h.start..end,
        });
    }
    out
}

/// The chunks of `content`: each section's own range, cut to at most
/// [`MAX_CHUNK_BYTES`]. At least one chunk, even for empty content.
pub fn split(content: &str) -> Vec<Chunk<'_>> {
    let mut chunks = Vec::new();
    for section in sections(content) {
        for range in pieces(content, section.own.clone()) {
            chunks.push(Chunk {
                ordinal: chunks.len() as u32,
                heading_level: section.heading_level,
                heading_path: section.heading_path.clone(),
                anchor: section.anchor.clone(),
                text: &content[range],
            });
        }
    }
    if chunks.is_empty() {
        chunks.push(Chunk {
            ordinal: 0,
            heading_level: 0,
            heading_path: Vec::new(),
            anchor: String::new(),
            text: "",
        });
    }
    chunks
}

/// The GitHub-style slug of a heading's text: lowercase; characters other
/// than letters, digits, spaces, `-` and `_` removed; spaces as `-`.
pub fn slug(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// The anchors taken so far in one page. `""` is always taken: it is the text
/// before the first heading.
struct Anchors {
    used: HashSet<String>,
    next: HashMap<String, usize>,
}

impl Default for Anchors {
    fn default() -> Self {
        Self {
            used: HashSet::from([String::new()]),
            next: HashMap::new(),
        }
    }
}

impl Anchors {
    fn take(&mut self, base: &str) -> String {
        let mut anchor = base.to_string();
        if self.used.contains(&anchor) {
            let n = self.next.entry(base.to_string()).or_insert(0);
            loop {
                *n += 1;
                anchor = format!("{base}-{n}");
                if !self.used.contains(&anchor) {
                    break;
                }
            }
        }
        self.used.insert(anchor.clone());
        anchor
    }
}

/// One heading line: where it starts, its level and its text.
struct Heading {
    start: usize,
    level: u8,
    text: String,
}

/// Every heading line outside a fenced code block, in page order.
fn headings(content: &str) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut fence: Option<Fence> = None;
    let mut start = 0;
    for line in content.split_inclusive('\n') {
        match &fence {
            Some(open) if open.closed_by(line) => fence = None,
            Some(_) => {}
            None => {
                if let Some(open) = Fence::opened_by(line) {
                    fence = Some(open);
                } else if let Some((level, text)) = heading(line) {
                    out.push(Heading { start, level, text });
                }
            }
        }
        start += line.len();
    }
    out
}

/// `#` to `######` at the start of the line, then a space; the text is the
/// rest of the line, trimmed.
fn heading(line: &str) -> Option<(u8, String)> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    if level == 0 || level > MAX_HEADING_LEVEL || line.as_bytes().get(level) != Some(&b' ') {
        return None;
    }
    Some((level as u8, line[level..].trim().to_string()))
}

/// An open fence: its character and its length.
struct Fence {
    marker: u8,
    len: usize,
}

impl Fence {
    /// At most three spaces, then three or more backticks or tildes. A
    /// backtick fence's info string holds no backtick (CommonMark).
    fn opened_by(line: &str) -> Option<Self> {
        let rest = indented(line)?;
        let marker = *rest.as_bytes().first()?;
        if marker != b'`' && marker != b'~' {
            return None;
        }
        let len = rest.bytes().take_while(|b| *b == marker).count();
        if len < 3 || (marker == b'`' && rest[len..].contains('`')) {
            return None;
        }
        Some(Self { marker, len })
    }

    /// At most three spaces, the same character at least as many times, then
    /// only whitespace.
    fn closed_by(&self, line: &str) -> bool {
        let Some(rest) = indented(line) else {
            return false;
        };
        let len = rest.bytes().take_while(|b| *b == self.marker).count();
        len >= self.len && rest[len..].trim().is_empty()
    }
}

/// The line after at most three leading spaces; `None` when it is indented
/// more (an indented code line, never a fence).
fn indented(line: &str) -> Option<&str> {
    let spaces = line.bytes().take_while(|b| *b == b' ').count();
    (spaces <= 3).then(|| &line[spaces..])
}

/// `range` of `content` as pieces of at most [`MAX_CHUNK_BYTES`]: cut at
/// blank lines, then at line ends, then at character boundaries, packed
/// greedily in order. Empty when `range` is.
fn pieces(content: &str, range: Range<usize>) -> Vec<Range<usize>> {
    if range.len() <= MAX_CHUNK_BYTES {
        return if range.is_empty() {
            Vec::new()
        } else {
            vec![range]
        };
    }
    let mut atoms = Vec::new();
    for paragraph in paragraphs(content, range) {
        if paragraph.len() <= MAX_CHUNK_BYTES {
            atoms.push(paragraph);
            continue;
        }
        for line in lines(content, paragraph) {
            if line.len() <= MAX_CHUNK_BYTES {
                atoms.push(line);
            } else {
                atoms.extend(characters(content, line));
            }
        }
    }
    pack(atoms)
}

/// Adjacent atoms joined while the join stays within [`MAX_CHUNK_BYTES`].
fn pack(atoms: Vec<Range<usize>>) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for atom in atoms {
        match out.last_mut() {
            Some(last) if atom.end - last.start <= MAX_CHUNK_BYTES => last.end = atom.end,
            _ => out.push(atom),
        }
    }
    out
}

/// The lines of `range`, each with its line end.
fn lines(content: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = range.start;
    for line in content[range].split_inclusive('\n') {
        out.push(start..start + line.len());
        start += line.len();
    }
    out
}

/// The paragraphs of `range`: each ends after its run of blank lines, so a cut
/// between two paragraphs is a cut at a blank line.
fn paragraphs(content: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut after_blank = false;
    for line in lines(content, range) {
        let blank = content[line.clone()].trim().is_empty();
        match out.last_mut() {
            Some(last) if !(after_blank && !blank) => last.end = line.end,
            _ => out.push(line),
        }
        after_blank = blank;
    }
    out
}

/// `range` cut into pieces of at most [`MAX_CHUNK_BYTES`], each ending on a
/// character boundary.
fn characters(content: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = range.start;
    while start < range.end {
        let mut end = (start + MAX_CHUNK_BYTES).min(range.end);
        while !content.is_char_boundary(end) {
            end -= 1;
        }
        out.push(start..end);
        start = end;
    }
    out
}

#[cfg(test)]
mod tests;
