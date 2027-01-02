//! The sweep knobs in the chart (wiki plan W11): `retention.tombstoneDays`
//! (ADR-1721: "schema-required with no default"), `retention.claimDays`
//! (ADR-1841, WO5) and `tombstoneSweep.pagesPerPass`, the page cap `N`.
//!
//! Each bound is pinned by a literal (ADR-0599) and against the binary's own
//! constant, so the schema and `boot::retention` cannot drift apart.

use std::path::PathBuf;

use serde_json::Value;
use yadgar_wiki_db::boot;

fn read(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn schema() -> Value {
    serde_json::from_str(&read("chart/values.schema.json")).expect("the schema is JSON")
}

fn block(name: &str) -> Value {
    schema()["properties"][name].clone()
}

fn leaf(block_name: &str, key: &str) -> Value {
    block(block_name)["properties"][key].clone()
}

fn required(value: &Value) -> Vec<String> {
    value["required"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|v| v.as_str().expect("a key").to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// A top-level key of a YAML file that is not commented out.
fn top_level_key(relative: &str, key: &str) -> bool {
    read(relative).lines().any(|line| {
        line.strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(':'))
    })
}

#[test]
fn tombstone_days_is_a_required_integer_of_at_least_1() {
    let leaf = leaf("retention", "tombstoneDays");
    assert_eq!(leaf["type"], "integer");
    assert_eq!(leaf["minimum"], 1);
    assert_eq!(leaf["maximum"], 3650);
    assert!(required(&block("retention")).contains(&"tombstoneDays".to_string()));
    assert!(required(&schema()).contains(&"retention".to_string()));
}

#[test]
fn claim_days_is_a_required_integer_with_no_default() {
    let leaf = leaf("retention", "claimDays");
    assert_eq!(leaf["type"], "integer");
    assert_eq!(leaf["minimum"], 2);
    assert_eq!(leaf["maximum"], 3650);
    assert!(required(&block("retention")).contains(&"claimDays".to_string()));
}

#[test]
fn values_yaml_holds_no_default_for_either_window() {
    assert!(
        !top_level_key("chart/values.yaml", "retention"),
        "chart/values.yaml must not ship a retention block (ADR-1721, ADR-1841)"
    );
    assert!(leaf("retention", "tombstoneDays").get("default").is_none());
    assert!(leaf("retention", "claimDays").get("default").is_none());
}

#[test]
fn the_ci_values_state_both_windows_so_offline_renders_have_one() {
    let ci = read("chart/ci/values.yaml");
    assert!(top_level_key("chart/ci/values.yaml", "retention"), "{ci}");
    assert!(ci.contains("  claimDays: 30"), "{ci}");
    assert!(ci.contains("  tombstoneDays: 30"), "{ci}");
}

#[test]
fn the_page_cap_is_required_bounded_and_ships_100() {
    let leaf = leaf("tombstoneSweep", "pagesPerPass");
    assert_eq!(leaf["type"], "integer");
    assert_eq!(leaf["minimum"], 1);
    assert_eq!(leaf["maximum"], 10_000);
    assert!(required(&block("tombstoneSweep")).contains(&"pagesPerPass".to_string()));
    assert!(required(&schema()).contains(&"tombstoneSweep".to_string()));
    assert!(read("chart/values.yaml").contains("tombstoneSweep:\n  pagesPerPass: 100\n"));
}

#[test]
fn the_schema_bounds_are_the_binarys() {
    for (block_name, key, min, max) in [
        (
            "retention",
            "claimDays",
            boot::CLAIM_DAYS_MIN,
            boot::CLAIM_DAYS_MAX,
        ),
        (
            "retention",
            "tombstoneDays",
            boot::TOMBSTONE_DAYS_MIN,
            boot::TOMBSTONE_DAYS_MAX,
        ),
        (
            "tombstoneSweep",
            "pagesPerPass",
            boot::PAGES_PER_PASS_MIN,
            boot::PAGES_PER_PASS_MAX,
        ),
    ] {
        let leaf = leaf(block_name, key);
        assert_eq!(leaf["minimum"], min, "{block_name}.{key}");
        assert_eq!(leaf["maximum"], max, "{block_name}.{key}");
    }
}

#[test]
fn the_deployment_renders_each_variable_from_its_own_key() {
    let deployment = read("chart/templates/deployment.yaml");
    for (var, key) in [
        (boot::CLAIM_DAYS_KEY, "\"claimDays\" nil (.Values.retention"),
        (
            boot::TOMBSTONE_DAYS_KEY,
            "\"tombstoneDays\" nil (.Values.retention",
        ),
        (
            boot::PAGES_PER_PASS_KEY,
            "\"pagesPerPass\" nil (.Values.tombstoneSweep",
        ),
    ] {
        let at = deployment
            .find(&format!("- name: {var}\n"))
            .unwrap_or_else(|| panic!("the Deployment renders no {var}"));
        let value_line = deployment[at..].lines().nth(1).expect("a value line");
        assert!(value_line.contains("required"), "{var}: {value_line}");
        assert!(value_line.contains(key), "{var}: {value_line}");
    }
}
