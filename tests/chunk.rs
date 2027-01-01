//! W9: the splitter (plan, Design "Chunks and search"; ADR-1679), and the
//! chunk rows each write keeps. The splitter cases are PURE and run wherever
//! `cargo test` does; the chunk-row cases run against a real PostgreSQL 17
//! (`YADGAR_TEST_PG_DSN`).

mod support;

use std::path::PathBuf;

use support::wiki::*;
use support::World;
use yadgar_wiki_db::chunk::{sections, split, Chunk, MAX_CHUNK_BYTES};
use yadgar_wiki_db::pb::yadgar::wiki::v1::WikiPage;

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

// ── The chunk rows (W9 criterion 5) ─────────────────────────────────────────

/// One chunk row, as stored.
#[derive(Debug, PartialEq)]
struct Row {
    version: i64,
    ordinal: i32,
    heading_level: i16,
    heading_path: Vec<String>,
    anchor: String,
    text: String,
    sha_matches: bool,
    search_text: String,
}

async fn chunk_rows(world: &World, id: &str) -> Vec<Row> {
    use sqlx::Row as _;
    let found = sqlx::query(
        "SELECT version, ordinal, heading_level, heading_path, anchor, text, \
         text_sha256 = sha256(convert_to(text, 'UTF8')) AS sha_matches, search_text \
         FROM wiki_page_chunk WHERE page_id = $1 ORDER BY ordinal",
    )
    .bind(id)
    .fetch_all(&world.pool)
    .await
    .expect("chunk rows");
    found
        .iter()
        .map(|r| {
            let path: sqlx::types::Json<Vec<String>> = r.get("heading_path");
            Row {
                version: r.get("version"),
                ordinal: r.get("ordinal"),
                heading_level: r.get("heading_level"),
                heading_path: path.0,
                anchor: r.get("anchor"),
                text: r.get("text"),
                sha_matches: r.get("sha_matches"),
                search_text: r.get("search_text"),
            }
        })
        .collect()
}

/// The rows are the splitter's chunks of `content` at `version`, with the
/// digest and the search text the plan names.
fn assert_rows_are(rows: &[Row], version: i64, title: &str, content: &str) {
    let chunks = split(content);
    assert_eq!(rows.len(), chunks.len(), "one row per chunk");
    for (row, chunk) in rows.iter().zip(&chunks) {
        assert_eq!(row.version, version, "{row:?}");
        assert_eq!(row.ordinal as u32, chunk.ordinal);
        assert_eq!(row.heading_level, i16::from(chunk.heading_level));
        assert_eq!(row.heading_path, chunk.heading_path);
        assert_eq!(row.anchor, chunk.anchor);
        assert_eq!(row.text, chunk.text);
        assert!(row.sha_matches, "text_sha256 is the SHA-256 of the text");
        assert_eq!(
            row.search_text,
            format!("{title}\n{}\n{}", chunk.heading_path.join(" "), chunk.text)
        );
    }
}

const CONTENT: &str = "intro\n# A\nx\n## B\ny\n# A\nz\n";

/// Criterion: given a create, every chunk row of the page carries version 1.
#[tokio::test]
async fn a_create_writes_the_chunk_rows_of_version_1() {
    let world = World::fresh("wiki_db_chunk_create").await;
    let id = world.created(&s1(), page("Chunks", CONTENT)).await;
    assert_rows_are(&chunk_rows(&world, &id).await, 1, "Chunks", CONTENT);

    let big = fixture("utf8.txt");
    let id = world.created(&s1(), page("Big", &big)).await;
    let rows = chunk_rows(&world, &id).await;
    assert!(rows.len() > 5, "{} rows", rows.len());
    assert_rows_are(&rows, 1, "Big", &big);
}

/// Empty content is one chunk row, so a title-only match can find the page.
#[tokio::test]
async fn empty_content_is_one_chunk_row() {
    let world = World::fresh("wiki_db_chunk_empty").await;
    let id = world.created(&s1(), page("Only a title", "")).await;
    let rows = chunk_rows(&world, &id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].search_text, "Only a title\n\n");
}

/// Criterion: an update of the content, or of the title alone, to version 2
/// leaves every chunk row at version 2 and no version-1 row; so does an update
/// of neither (the version moved).
#[tokio::test]
async fn an_update_replaces_every_chunk_row_with_the_new_versions() {
    let world = World::fresh("wiki_db_chunk_update").await;
    let id = world.created(&s1(), page("Chunks", CONTENT)).await;
    world.edited(&s1(), &id, 1, "# New\nbody\n").await;
    assert_rows_are(&chunk_rows(&world, &id).await, 2, "Chunks", "# New\nbody\n");

    let titled = WikiPage {
        title: "Renamed".into(),
        ..Default::default()
    };
    world
        .update(&s1(), &id, 2, titled, &["title"])
        .await
        .expect("title");
    assert_rows_are(
        &chunk_rows(&world, &id).await,
        3,
        "Renamed",
        "# New\nbody\n",
    );

    let tagged = WikiPage {
        tags: vec![T1.into()],
        ..Default::default()
    };
    world
        .update(&s1(), &id, 3, tagged, &["tags"])
        .await
        .expect("tags");
    assert_rows_are(
        &chunk_rows(&world, &id).await,
        4,
        "Renamed",
        "# New\nbody\n",
    );
}

/// Criterion: a reader that runs during an update sees either only the old
/// version's rows or only the new one's, never a mix and never none.
#[tokio::test]
async fn a_reader_during_updates_sees_one_version_only() {
    let world = World::fresh("wiki_db_chunk_reader").await;
    let big = fixture("utf8.txt");
    let id = world.created(&s1(), page("Big", &big)).await;
    let pool = world.pool.clone();
    let reader_id = id.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = stop.clone();
    let reader = tokio::spawn(async move {
        let mut reads = 0u32;
        while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
            let versions: Vec<i64> = sqlx::query_scalar(
                "SELECT DISTINCT version FROM wiki_page_chunk WHERE page_id = $1",
            )
            .bind(&reader_id)
            .fetch_all(&pool)
            .await
            .expect("read");
            assert_eq!(versions.len(), 1, "one version at a time: {versions:?}");
            reads += 1;
        }
        reads
    });
    for v in 1..=20u64 {
        let text = if v % 2 == 0 {
            big.clone()
        } else {
            format!("# V{v}\n{big}")
        };
        world.edited(&s1(), &id, v, &text).await;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let reads = reader.await.expect("reader");
    assert!(reads > 0, "the reader ran");
}
