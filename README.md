# wiki-db

The `wiki` module's **`-db` twin**: the only writer of wiki pages, serving
`yadgar.wiki.v1.WikiDbService` over gRPC on **PostgreSQL 17 or later**. Only
`wiki` calls it (D4). It holds no business rules — the boundary is the job.

Decisions in [`yadgarhq/docs`](https://github.com/yadgarhq/docs): D4 (the twin as
connection concentrator), D5 (one call, one transaction), D7 (capabilities, not
SQL dialects), D69 (the boot check), D70 (how the protos get here), ADR-1633
(the wiki module), ADR-1638 (PostgreSQL). The build plan is
`plans/the-wiki-module.md`.

## What this release serves

Stages W2, W3 and W4 of the plan: boot, TLS, the schema and the chart (W2);
`CreateWikiPage`, `GetWikiPage`, `BatchGetWikiPages` and `ListWikiPages` (W3);
and `UpdateWikiPage`, `DeleteWikiPage`, `ListWikiPageVersions`,
`GetWikiPageVersion` and `LookupWrite` (W4). A PROJECT page is readable inside
its project only while the chart states both `projectValidation` knobs
`enforcing`; otherwise it reads as owner-only (wiki plan WO18 (g)). Writes are
owner-only compare-and-set at READ COMMITTED: the claim, then the page row
lock, then the version row copied from the locked row. A delete is soft and
writes no version row. History reads are gated on the current page's read
predicate.

| Migration | Name                       | What it does                                                                                                                                     |
| --------- | -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| 1         | `create_wiki_page`         | The page row: `Meta` columns, `name` (`COLLATE "C"`, may be empty), `title`, `content TEXT`, `content_bytes`; the `(project_id, name, id)` index |
| 2         | `create_wiki_page_version` | One row per page version, primary key `(page_id, version)`, with no foreign key to `wiki_page`                                                   |
| 3         | `wiki_write_claim`         | The idempotency claim table, in `yadgar-store`'s PostgreSQL claim-unit shape (ADR-1620); `idem_key` is `VARCHAR(255)`, fingerprints 32 bytes     |

Ids, names and keys are `COLLATE "C"`: byte equality (ADR-1808, ADR-1670) and
byte order. Migrations are appended, never edited; `tests/migrations_frozen.rs`
pins each digest.

## The protos are vendored, not fetched

`proto/` is a **subset** of [`yadgarhq/proto`](https://github.com/yadgarhq/proto),
exported at the tag in `PROTO_VERSION` for the packages in `PROTO_PATHS`.

```bash
make proto      # refresh from the pin — the only sanctioned way to change proto/
```

CI re-runs that export and **fails on any difference**.

## Boot order is a decision, not wiring

Engine check → migrate → serve, and the process does not listen until all three
succeed.

The engine check runs on a connection of its own, before the pool exists. It
refuses anything but PostgreSQL 17 or later (ADR-1638): a MariaDB or MySQL server
is refused with a sentence that names the engine. The check reads
`server_version_num` and asserts `transactions`, `row-locking` and `json`,
recording the version it saw. On the same connection, `yadgar-store` v0.9.0's
`probe::pg::probe_into` probes `vector` and `fulltext-bm25`.

This release requires `transactions` and `row-locking` only. `vector` and
`fulltext-bm25` are probed and recorded, and neither is required until W9 adds
the chunk index.

## Installing

Install wiki-db from the published OCI chart: `helm install wiki-db oci://ghcr.io/yadgarhq/charts/wiki-db --version <version>`. The release pins that chart to the image digest.

With `database.create: true` the chart renders a CloudNativePG `Cluster` named
`database.host` without its `-rw` suffix, on the estate's PostgreSQL 17 image
(ADR-1821 D1). CloudNativePG creates the database `database.name`, its owner
`database.user`, and the Secret `<cluster>-app` the pod mounts. The defaults
name the Cluster `wiki-db-pg` (`database.host: wiki-db-pg-rw`,
`database.passwordSecret: wiki-db-pg-app`), because a Cluster named `wiki-db`
collides with the chart's ServiceAccount and never bootstraps; a render check
refuses that name. The operator itself is `yadgarhq/platform`'s (P10a).

## Local development

```bash
podman run -d --name wikidb -p 5432:5432 -e POSTGRES_PASSWORD=ci postgres:17
export YADGAR_TEST_PG_DSN='postgres://postgres:ci@127.0.0.1:5432/postgres'
cargo test
```

W2 needs no extension, so upstream `postgres:17` serves. CI runs the estate's
image (ADR-1821). Each test creates its own database, so the DSN's user must be
allowed to create databases.

The tests read `YADGAR_TEST_PG_DSN` and never `YADGAR_TEST_DSN`, which stays the
MariaDB DSN for other repositories. They **panic** rather than skip without it.
Every per-test database starts with `wiki_db_` (`.fleet-test-db.json`).

`protoc` must be on `PATH` — types are generated from the contract, never
hand-written (D16).

## Configuration

| variable                                                        | required? — and what the chart renders                                                        |                                                                                                                                                                                                                                                                                                                                                                                        |
| --------------------------------------------------------------- | --------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `DB_HOST` / `DB_PORT` / `DB_NAME` / `DB_USER`                   | required — from `database.host` / `.port` / `.name` / `.user`                                 |                                                                                                                                                                                                                                                                                                                                                                                        |
| `DB_PASSWORD_FILE`                                              | required — `/var/run/secrets/wiki-db/password`                                                | a mounted Secret the operator issued (D58) — never an env var                                                                                                                                                                                                                                                                                                                          |
| `DB_MAX_CONNECTIONS` / `REPLICAS` / `DB_ENGINE_MAX_CONNECTIONS` | required — from `database.maxConnections`, the replica count, `database.engineMaxConnections` | the product is checked at boot and refused if it would exhaust the engine (D4)                                                                                                                                                                                                                                                                                                         |
| `DB_MIGRATION_LOCK_TIMEOUT_SECONDS`                             | required — from `database.migrationLockTimeoutSeconds`                                        | seconds a replica waits for another replica's migration lock; range 1..590 (`chart/values.schema.json`). Absent, empty, not a whole number or below 1 refuses the boot, naming the variable and the chart key (ADR-0569, ADR-0837)                                                                                                                                                     |
| `DB_ACQUIRE_TIMEOUT_SECONDS`                                    | required — from `database.acquireTimeoutSeconds`                                              | seconds the pool waits for a free connection; range 1..13, kept below the caller's 14s request timeout (ADR-1006). Absent, empty or not a whole number refuses the boot, naming the variable and the chart key (ADR-0569, ADR-0837)                                                                                                                                                    |
| `DB_IDLE_TIMEOUT_SECONDS`                                       | required — from `database.idleTimeoutSeconds`                                                 | seconds an idle connection is kept before the pool closes it; minimum 1 (`chart/values.schema.json`). Absent, empty or not a whole number refuses the boot, naming the variable and the chart key (ADR-0569, ADR-0837)                                                                                                                                                                 |
| `DB_MAX_LIFETIME_SECONDS`                                       | required — from `database.maxLifetimeSeconds`                                                 | seconds before the pool retires a connection however busy it is; minimum 1 (`chart/values.schema.json`). Absent, empty or not a whole number refuses the boot, naming the variable and the chart key (ADR-0569, ADR-0837)                                                                                                                                                              |
| `DB_ENGINE_OPERATOR_RESERVE`                                    | required — from `database.engineOperatorReserve`                                              | connections kept back for an operator in the headroom check of D4; minimum 1, and `store` refuses zero at boot (ADR-0849). Absent, empty or not a whole number refuses the boot, naming the variable and the chart key (ADR-0569, ADR-0837)                                                                                                                                            |
| `DB_SSL_CA_FILE`                                                | optional — rendered only when `database.sslCaSecret` names a Secret                           | the certificate authority `verify-full` checks the engine's certificate against (CloudNativePG's `<cluster>-ca`, key `ca.crt`). Unset means sqlx's own trust store — the PUBLIC web roots — so `verify-full` against a privately-signed engine is refused without this. Setting it WIDENS the trust set rather than replacing it. Inert under the non-verifying modes                  |
| `DB_SSL_MODE`                                                   | required — from `database.sslMode`                                                            | libpq's `sslmode`, for BOTH D7's boot engine check and the serving pool: `disable`, `allow`, `prefer`, `require`, `verify-full`. An unrecognised value (MariaDB's `required` among them) refuses the boot. `verify-ca` PARSES but no connection can be built with it: it names a check sqlx does not perform, so `store` refuses it at boot and the process exits naming `verify-full` |
| `LISTEN`                                                        | required — `0.0.0.0:50051`, matching the chart's `containerPort`                              |                                                                                                                                                                                                                                                                                                                                                                                        |
| `LISTEN_MAX_CONCURRENT_STREAMS`                                 | required — `server.limits.maxConcurrentStreams` (256)                                         | HTTP/2 streams per connection; range 1..10000 (ADR-1006)                                                                                                                                                                                                                                                                                                                               |
| `LISTEN_KEEPALIVE_INTERVAL_SECS`                                | required — `server.limits.keepaliveIntervalSeconds` (30)                                      | range 1..3600                                                                                                                                                                                                                                                                                                                                                                          |
| `LISTEN_KEEPALIVE_TIMEOUT_SECS`                                 | required — `server.limits.keepaliveTimeoutSeconds` (10)                                       | range 1..600, and below the interval; the chart refuses a pair that is not                                                                                                                                                                                                                                                                                                             |
| `LISTEN_MAX_HEADER_LIST_BYTES`                                  | required — `server.limits.maxHeaderListBytes` (16384)                                         | range 1024..1048576                                                                                                                                                                                                                                                                                                                                                                    |
| `LISTEN_MAX_CONNECTION_AGE_SECS`                                | required — `server.limits.maxConnectionAgeSeconds` (1800)                                     | range 1..86400; seconds a connection lives before GOAWAY. Read by yadgar-lifecycle from v0.4.0 on, ignored by older releases                                                                                                                                                                                                                                                           |
| `PROJECT_VALIDATION_MODE` / `PROJECT_VALIDATION_ORG_GRANTS`     | required — from `projectValidation.mode` / `.orgGrants`                                       | each `counting` or `enforcing`, as the gateway's chart states it; the PROJECT read arm is on only when both are `enforcing` (ADR-1672, WO18 (g)). Absent, empty or any other value refuses the boot, naming the variable                                                                                                                                                               |

## The Service is headless, deliberately

A normal Service balances at L4, and a gRPC client holds one long-lived HTTP/2
connection — so it would pin to a single pod and leave the rest idle.
`clusterIP: None` publishes every pod address and the client balances across them
(D23).

## Releases

`v0.1.0` is the template skeleton, before W2. Every later version is derived
from the Changelog of each merge.
