//! This module's migrations. `yadgar-store` runs them; it never holds them (D7).
//!
//! Migrations are APPENDED, never edited. Every one of them runs against a live
//! database, and a store that has applied version 1 never applies it again. So
//! a correction to an old migration reaches only new installations.
//!
//! One function each rather than one list of literals: a migration is an
//! independent, immutable unit, and a name puts its reasoning next to its SQL.
//!
//! **THE SKELETON HAS NO MIGRATION.** Add the module's first table as version 1
//! in [`all`], for example:
//!
//! ```text
//! fn create_widget() -> Migration {
//!     Migration { version: 1, name: "create_widget".into(), sql: "CREATE TABLE ...".into() }
//! }
//! ```
//!
//! With the first migration, copy yadgarhq/task-db's `tests/migrations_frozen.rs`
//! and `tests/upgrade.rs`: they hold each shipped migration byte for byte.

use yadgar_store::migrate::{Migration, MigrationError, MigrationSet};

pub fn migrations() -> Result<MigrationSet, MigrationError> {
    MigrationSet::new(all())
}

fn all() -> Vec<Migration> {
    Vec::new()
}
