//! The sweep knobs (wiki plan W11): `retention.claimDays` (ADR-1841),
//! `retention.tombstoneDays` (ADR-1721) and `tombstoneSweep.pagesPerPass`, the
//! tombstone sweep's per-pass page cap `N`.
//!
//! The two windows are schema-required in the chart with no default, as
//! task-db's and memory-db's: the estate sets them. `pagesPerPass` is batch
//! tuning, shaped as `wiki`'s `forgetLoop.batchSize`: the chart ships 100 and
//! the schema requires it. None has a compiled-in default (ADR-0569). The
//! bounds are the chart schema's, and `tests/chart_values.rs` pins the two
//! copies together.
//!
//! - `retention.claimDays`: 2 to 3650, task-db's and memory-db's range.
//! - `retention.tombstoneDays`: 1 to 3650.
//! - `tombstoneSweep.pagesPerPass`: 1 to 10000.

use super::{env_parsed, BootError};

pub const CLAIM_DAYS_KEY: &str = "RETENTION_CLAIM_DAYS";
pub const CLAIM_DAYS_CHART_KEY: &str = "retention.claimDays";
/// The shortest claim window: a same-day retry still replays.
pub const CLAIM_DAYS_MIN: u32 = 2;
/// The longest claim window, ten years.
pub const CLAIM_DAYS_MAX: u32 = 3650;

pub const TOMBSTONE_DAYS_KEY: &str = "RETENTION_TOMBSTONE_DAYS";
pub const TOMBSTONE_DAYS_CHART_KEY: &str = "retention.tombstoneDays";
/// The shortest tombstone window: a deleted page survives at least one day.
pub const TOMBSTONE_DAYS_MIN: u32 = 1;
/// The longest tombstone window, ten years.
pub const TOMBSTONE_DAYS_MAX: u32 = 3650;

pub const PAGES_PER_PASS_KEY: &str = "TOMBSTONE_SWEEP_PAGES_PER_PASS";
pub const PAGES_PER_PASS_CHART_KEY: &str = "tombstoneSweep.pagesPerPass";
/// At least one page per pass, or the sweep never erases.
pub const PAGES_PER_PASS_MIN: u32 = 1;
/// At most 10000 pages per pass.
pub const PAGES_PER_PASS_MAX: u32 = 10_000;

/// The three sweep knobs, read and checked at boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub claim_days: u32,
    pub tombstone_days: u32,
    pub pages_per_pass: u32,
}

/// Read the three knobs, refusing an absent, empty, unparsable or
/// out-of-range value with the variable and the chart key named.
pub fn retention(env: impl Fn(&str) -> Option<String>) -> Result<Retention, BootError> {
    Ok(Retention {
        claim_days: bounded(
            &env,
            (CLAIM_DAYS_KEY, CLAIM_DAYS_CHART_KEY),
            CLAIM_DAYS_MIN..=CLAIM_DAYS_MAX,
            "below 2 a same-day retry stops replaying, and 3650 is ten years.",
        )?,
        tombstone_days: bounded(
            &env,
            (TOMBSTONE_DAYS_KEY, TOMBSTONE_DAYS_CHART_KEY),
            TOMBSTONE_DAYS_MIN..=TOMBSTONE_DAYS_MAX,
            "0 would erase a page at the first pass after its delete, and 3650 is ten years.",
        )?,
        pages_per_pass: bounded(
            &env,
            (PAGES_PER_PASS_KEY, PAGES_PER_PASS_CHART_KEY),
            PAGES_PER_PASS_MIN..=PAGES_PER_PASS_MAX,
            "0 would erase nothing, and 10000 bounds one pass.",
        )?,
    })
}

fn bounded(
    env: &impl Fn(&str) -> Option<String>,
    (key, chart_key): (&'static str, &'static str),
    range: std::ops::RangeInclusive<u32>,
    why: &'static str,
) -> Result<u32, BootError> {
    let value: u32 = env_parsed(env, key, chart_key)?;
    if range.contains(&value) {
        Ok(value)
    } else {
        Err(BootError::OutOfRange {
            key,
            chart_key,
            value,
            min: *range.start(),
            max: *range.end(),
            why,
        })
    }
}
