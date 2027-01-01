use super::*;

#[test]
fn slugs_are_github_style() {
    assert_eq!(slug("Ownership"), "ownership");
    assert_eq!(slug("Borrow Checker"), "borrow-checker");
    assert_eq!(slug("What's new? (v2.0)"), "whats-new-v20");
    assert_eq!(slug("snake_case and-dash"), "snake_case-and-dash");
    assert_eq!(slug("عنوان فارسی"), "عنوان-فارسی");
    assert_eq!(slug("Emoji 🦀 heading"), "emoji--heading");
    assert_eq!(slug("!!!"), "");
}

/// A repeat gets `-1`, `-2`; `""` is the text before the first heading, so an
/// empty slug is a repeat of it; a numbered slug another heading took is
/// skipped.
#[test]
fn anchors_never_repeat_in_one_page() {
    let mut anchors = Anchors::default();
    let taken: Vec<String> = ["a", "a", "a-1", "a", "", ""]
        .iter()
        .map(|base| anchors.take(base))
        .collect();
    assert_eq!(taken, ["a", "a-1", "a-1-1", "a-2", "-1", "-2"]);
}

#[test]
fn a_heading_is_one_to_six_hashes_then_a_space() {
    assert_eq!(heading("# A\n"), Some((1, "A".to_string())));
    assert_eq!(heading("###### F  \r\n"), Some((6, "F".to_string())));
    assert_eq!(heading("## B ##\n"), Some((2, "B ##".to_string())));
    assert_eq!(heading("####### G\n"), None);
    assert_eq!(heading("#A\n"), None);
    assert_eq!(heading(" # A\n"), None);
    assert_eq!(heading("#\n"), None);
}

#[test]
fn fences_open_and_close_as_commonmark_says() {
    assert!(Fence::opened_by("```\n").is_some());
    assert!(Fence::opened_by("   ~~~ rust\n").is_some());
    assert!(Fence::opened_by("    ```\n").is_none(), "four spaces");
    assert!(Fence::opened_by("``\n").is_none(), "two backticks");
    assert!(
        Fence::opened_by("``` a`b\n").is_none(),
        "backtick in the info"
    );
    let open = Fence::opened_by("````\n").expect("a fence");
    assert!(!open.closed_by("```\n"), "shorter");
    assert!(!open.closed_by("~~~~\n"), "another character");
    assert!(!open.closed_by("```` x\n"), "text after it");
    assert!(open.closed_by("`````  \n"));
}

/// An unclosed fence runs to the end: nothing after it is a heading.
#[test]
fn an_unclosed_fence_runs_to_the_end() {
    let found: Vec<String> = sections("# A\n```\n# B\n")
        .into_iter()
        .map(|s| s.anchor)
        .collect();
    assert_eq!(found, ["a"]);
}

/// A section read runs to the next heading of the same or a higher level; a
/// chunk to the next heading of any level.
#[test]
fn whole_runs_to_the_next_heading_of_the_same_or_higher_level() {
    let content = "# A\nx\n## B\ny\n# C\nz\n";
    let s = sections(content);
    assert_eq!(&content[s[0].whole.clone()], "# A\nx\n## B\ny\n");
    assert_eq!(&content[s[0].own.clone()], "# A\nx\n");
    assert_eq!(&content[s[1].whole.clone()], "## B\ny\n");
    assert_eq!(&content[s[2].whole.clone()], "# C\nz\n");
    assert_eq!(s[1].heading_path, ["A", "B"]);
}

/// A deeper heading after a shallower one drops the deeper path entries.
#[test]
fn a_shallower_heading_pops_the_path() {
    let s = sections("# A\n### C\n## B\n");
    let paths: Vec<Vec<String>> = s.into_iter().map(|s| s.heading_path).collect();
    assert_eq!(paths, [vec!["A"], vec!["A", "C"], vec!["A", "B"]]);
}

/// The cut prefers a blank line: a 500-byte paragraph and a 700-byte one of
/// seven lines become two chunks, cut at the blank line. Cutting at line ends
/// first would pack five of the seven lines after the first paragraph.
#[test]
fn a_cut_prefers_a_blank_line() {
    let first = format!("{}\n\n", "a".repeat(498));
    let second = format!("{}\n", "b".repeat(99)).repeat(7);
    let content = format!("{first}{second}");
    let cut: Vec<&str> = split(&content).iter().map(|c| c.text).collect();
    assert_eq!(cut, [first.as_str(), second.as_str()]);
}

/// Greedy packing: small paragraphs share a chunk until the next would pass
/// the bound.
#[test]
fn small_paragraphs_pack_greedily() {
    let para = format!("{}\n\n", "q".repeat(398)); // 400 bytes
    let content = para.repeat(5);
    let sizes: Vec<usize> = split(&content).iter().map(|c| c.text.len()).collect();
    assert_eq!(sizes, [800, 800, 400]);
}
