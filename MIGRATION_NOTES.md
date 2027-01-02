# Migration notes

## W11: the claim sweep and the tombstone sweep (yaadgaar #1016)

This release adds two chart keys with no default. The chart refuses to render
until both are set, and the binary refuses to boot without them:

- `retention.claimDays` (2 to 3650, ADR-1841): the D9 claim replay window. A
  `wiki_write` claim older than it is deleted, so a retry of that key after the
  window is a new write.
- `retention.tombstoneDays` (1 to 3650, ADR-1719 BGQ5, ADR-1721): a page
  deleted longer ago than this is erased with its version rows and chunk rows,
  seeded or not (WO7 (a)). The erase is final: no operator can restore it.

Set both in the estate values that render this chart, for example:

```yaml
retention:
  claimDays: 30
  tombstoneDays: 30
```

`tombstoneSweep.pagesPerPass` (1 to 10000) ships 100: the pages one sweep pass
erases at most. Change it only to slow or speed the erase.

Migration 8 adds `wiki_page.erase_started_at`, one nullable `ADD COLUMN`.
PostgreSQL rewrites no row.

The parent chart does not pin `wiki-db` yet, so ADR-1851's three-step order
has no parent step here. When the parent first pins `wiki-db`, set both keys
in its fixtures and estate values in the same change.
