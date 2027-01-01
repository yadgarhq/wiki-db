//! W9: the splitter (plan, Design "Chunks and search"; ADR-1679). PURE: no
//! engine, so these run wherever `cargo test` does.

use std::path::PathBuf;

use yadgar_wiki_db::chunk::{sections, split, Chunk, MAX_CHUNK_BYTES};

/// The five fixtures the criterion names, read from `tests/fixtures/chunk/`.
const FIXTURES: [&str; 5] = [
    "headings.txt",
    "fenced.txt",
    "paragraph_5000.txt",
    "line_3000.txt",
    "utf8.txt",
];

fn fixture(name: &str) -> String {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "fixtures",
        "chunk",
        name,
    ]
    .iter()
    .collect();
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn paths<'a>(chunks: &'a [Chunk<'_>]) -> Vec<Vec<&'a str>> {
    chunks
        .iter()
        .map(|c| c.heading_path.iter().map(String::as_str).collect())
        .collect()
}

fn anchors<'a>(chunks: &'a [Chunk<'_>]) -> Vec<&'a str> {
    chunks.iter().map(|c| c.anchor.as_str()).collect()
}

/// Criterion: for each fixture, the chunk texts in ordinal order concatenate
/// to the content byte for byte, every chunk is at most 1,024 bytes, and every
/// chunk ends on a character boundary (ADR-1679: "no overlap").
#[test]
fn every_fixture_splits_into_bounded_pieces_that_rebuild_the_content() {
    for name in FIXTURES {
        let content = fixture(name);
        let chunks = split(&content);
        let mut rebuilt = String::new();
        for (i, chunk) in chunks.iter().enumerate() {
            assert_eq!(chunk.ordinal as usize, i, "{name}: ordinals run from 0");
            assert!(
                chunk.text.len() <= MAX_CHUNK_BYTES,
                "{name}: chunk {i} is {} bytes",
                chunk.text.len()
            );
            assert!(!chunk.text.is_empty(), "{name}: chunk {i} is empty");
            rebuilt.push_str(chunk.text);
            assert!(
                content.is_char_boundary(rebuilt.len()),
                "{name}: chunk {i} ends inside a character"
            );
        }
        assert_eq!(rebuilt.as_bytes(), content.as_bytes(), "{name}");
    }
}

/// The fixtures are what the criterion says they are, so the test above
/// exercises every cut: a long paragraph, a long line, multi-byte text.
#[test]
fn the_fixtures_hold_what_the_criterion_names() {
    let paragraph = fixture("paragraph_5000.txt");
    let body = paragraph.split("\n\n").next().expect("a paragraph");
    assert_eq!(body.len() - "# Paragraph\n".len() + 1, 5000);
    assert!(!body.contains("\n\n"));

    let line = fixture("line_3000.txt");
    assert_eq!(line.trim_end_matches('\n').len(), 3000);
    assert!(!line.trim_end_matches('\n').contains('\n'));

    let utf8 = fixture("utf8.txt");
    assert!(
        utf8.chars().any(|c| c.len_utf8() == 4),
        "a 4-byte character"
    );
    assert!(
        utf8.chars().any(|c| c.len_utf8() == 3),
        "a 3-byte character"
    );
    assert!(
        utf8.chars().any(|c| c.len_utf8() == 2),
        "a 2-byte character"
    );

    let headings = fixture("headings.txt");
    let levels: Vec<u8> = sections(&headings)
        .iter()
        .map(|s| s.heading_level)
        .collect();
    assert_eq!(levels, [1, 2, 3, 4, 5, 6], "six levels, and no seventh");
}

/// A long paragraph is cut at line ends, never mid-line, when its lines fit.
#[test]
fn a_long_paragraph_is_cut_at_line_ends() {
    let content = fixture("paragraph_5000.txt");
    let chunks = split(&content);
    assert!(chunks.len() >= 5, "{} chunks", chunks.len());
    for chunk in &chunks[..chunks.len() - 1] {
        assert!(chunk.text.ends_with('\n'), "{:?}", chunk.text);
    }
}

/// A line longer than a chunk is cut at character boundaries, and multi-byte
/// text is never split inside a character.
#[test]
fn a_long_line_is_cut_at_character_boundaries() {
    let content = fixture("line_3000.txt");
    let sizes: Vec<usize> = split(&content).iter().map(|c| c.text.len()).collect();
    assert_eq!(sizes, [1024, 1024, 953]);

    let utf8 = fixture("utf8.txt");
    for chunk in split(&utf8) {
        assert!(std::str::from_utf8(chunk.text.as_bytes()).is_ok());
    }
}

/// Criterion: content `"# A\nx\n## B\ny\n# A\nz\n"` has chunks with heading
/// paths `["A"]`, `["A","B"]` and `["A"]` and anchors `a`, `b` and `a-1`.
#[test]
fn heading_paths_and_anchors_follow_the_headings() {
    let content = "# A\nx\n## B\ny\n# A\nz\n";
    let chunks = split(content);
    assert_eq!(paths(&chunks), [vec!["A"], vec!["A", "B"], vec!["A"]]);
    assert_eq!(anchors(&chunks), ["a", "b", "a-1"]);
    let texts: Vec<&str> = chunks.iter().map(|c| c.text).collect();
    assert_eq!(texts, ["# A\nx\n", "## B\ny\n", "# A\nz\n"]);
    let levels: Vec<u8> = chunks.iter().map(|c| c.heading_level).collect();
    assert_eq!(levels, [1, 2, 1]);
}

/// Criterion: a `# C` line inside a fenced code block starts no section.
#[test]
fn a_heading_line_inside_a_fence_starts_no_section() {
    let content = "# A\n```\n# C\n```\nafter\n";
    let chunks = split(content);
    assert_eq!(anchors(&chunks), ["a"]);
    assert_eq!(chunks[0].text, content);

    let fenced = fixture("fenced.txt");
    let found: Vec<String> = sections(&fenced).into_iter().map(|s| s.anchor).collect();
    assert_eq!(found, ["before", "after"]);
}

/// Text before the first heading is a section with an empty path and the
/// anchor `""`.
#[test]
fn text_before_the_first_heading_has_an_empty_path_and_anchor() {
    let chunks = split("intro\n# A\nx\n");
    assert_eq!(anchors(&chunks), ["", "a"]);
    assert_eq!(paths(&chunks), [vec![], vec!["A"]]);
    assert_eq!(chunks[0].heading_level, 0);
}

/// Empty content is one empty chunk, so every page has a chunk row.
#[test]
fn empty_content_is_one_empty_chunk() {
    let chunks = split("");
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].text, "");
    assert_eq!(chunks[0].anchor, "");
    assert!(chunks[0].heading_path.is_empty());
}
