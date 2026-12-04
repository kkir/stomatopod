# Architecture

Stomatopod is a **self-hosted, single-owner** web analytics appliance. Storage
is **embedded only** (SQLite metadata + WAL + Parquet on a local volume). The
workspace is split so library crates can be reused from a separate product
(for example a multi-tenant SaaS) without pulling in the dashboard or appliance
bootstrap.

## Crate map

```
stomatopod-core              domain, traits, query DTOs, errors, config
       │
       ├─ stomatopod-store           EmbeddedBackend (Parquet/WAL/SQLite/DataFusion)
       │
       └─ stomatopod-ingest          beacon handler, batcher, geo, UA
              │
              └─ stomatopod-alerts   evaluator, webhook/slack sinks, SSRF guards
                     │
                     └─ stomatopod-api    axum REST, auth middleware, state, digest, openapi
                            │
                            ├─ stomatopod-app   Topcoat console at / (reads AppState, calls the API in-process)
                            │
                            └─ stomatopod-web   `stomatopod` serve binary: API + console

stomatopod-www  (SSG marketing / GitHub Pages) ── stomatopod-ui  (marketing components + theme CSS)

bin/stoma, bin/seed          CLI and demo seeder
```

| Crate | Role |
|-------|------|
| `stomatopod-core` | `StorageBackend` / `MetaStore` traits, domain types, query DTOs |
| `stomatopod-store` | Self-host embedded engine only |
| `stomatopod-ingest` | Browser/server event ingest pipeline |
| `stomatopod-alerts` | Analytics alert evaluation and delivery |
| `stomatopod-api` | HTTP API and appliance auth (no UI) |
| `stomatopod-ui` | Dioxus components and brand CSS for the marketing site |
| `stomatopod-app` | Topcoat console: server-rendered pages, SVG charts, one UI SDK web component |
| `stomatopod-web` | Process wiring and the server binary; mounts `stomatopod-app` at `/` |
| `stomatopod-www` | Static marketing site (Dioxus SSG) |

## Data model

Two kinds of data, both keyed by a **source** (the `Site` struct, aliased as
`Source`, with a `kind` of `web`, `http`, `otlp` or `file`):

| Type | Shape | Storage |
|------|-------|---------|
| Event | name, timestamp, JSON properties (+ web columns for tracker events) | `<data>/parquet/<source>/date=<day>/`, WAL in `<data>/wal/` |
| Metric point | name, timestamp, f64 value, string tags | `<data>/metrics/<source>/date=<day>/`, WAL in `<data>/wal-metrics/` |

| Metric rollup | name, bucket start, tags, sum/count/min/max | `<data>/rollups-1m/<source>/date=<day>/`, `<data>/rollups-1h/...` |

Metric tags are stored as canonical JSON. Series queries aggregate per
`(bucket, tag set)` in DataFusion, then filter and group by tag value in Rust.

Rollups (`store::embedded::rollups`) hold partial aggregates, which combine,
so the same bucket can sit in several files. The metrics writer writes the
partials of every flush next to the raw file (under a lock shared with the
compactor). A background compactor merges today's small files and rebuilds
each closed day from raw points into one `c-*.parquet` file per level, which
also backfills days written before rollups existed; once raw points are
pruned (`metric_raw_retention_days`) it merges the rollup files instead.
A series query reads the coarsest rollup that divides its bucket width, and
the result's `resolution_secs` says which one answered.

OTLP/HTTP metrics (`/v1/metrics`) are decoded in `stomatopod-ingest::otlp`
with hand-written prost messages for the metrics subset of the schema (the
official field numbers, so any exporter's protobuf decodes, and serde for
OTLP/JSON), then flattened into metric points. OTLP/gRPC
(`MetricsService/Export`) is served by `stomatopod-api::routes::otlp_grpc` on
the same port: axum's `http2` feature lets the server accept HTTP/2 cleartext,
and the handler speaks gRPC framing and trailers itself, so there is no gRPC
server dependency.

### SQL

`StorageBackend::run_sql` builds a fresh DataFusion `SessionContext` per
request with only the caller's tables registered, `events`, `metrics`,
`metrics_1m` and `metrics_1h`, all pointed at the caller's source directories (`store::embedded::sql`). Nothing
else is visible, DDL, DML and `SET`/other statements are refused through
`SQLOptions`, and each request has a 512 MB memory pool, a 30 s timeout and a
10,000-row cap. Saved queries are rows in the SQLite `saved_queries` table,
unique by `(site_id, name)`.

## Trait boundary

All query and metadata access goes through:

- `stomatopod_core::traits::StorageBackend` - event write + analytics queries
- `stomatopod_core::traits::MetaStore` - sites, users, funnels, alerts, keys, digests

Ingest and API code hold `Arc<dyn StorageBackend>` / `Arc<dyn MetaStore>`. Concrete
backends are constructed only at process start (appliance: embedded store).

## Multi-tenant SaaS plug-in model

The **data model is org-aware** (`Organization`, `Site.org_id`, `User.org_id`,
API keys scoped by org/site). Analytics events are keyed by `site_id`. The
**product shell is single-owner**: first-boot creates one org and one admin;
handlers often resolve "the" org as the first listed org.

A private multi-tenant SaaS can:

1. Depend on `stomatopod-core` (and optionally `ingest` / `alerts`).
2. Implement `StorageBackend` + `MetaStore` against production storage.
3. Provide its own auth, org routing, billing, and UI.
4. Skip `stomatopod-store`, appliance bootstrap, and (usually) `stomatopod-web`.

```
  OSS (AGPL-3.0)      core + ingest + alerts
                           │
  Private SaaS        implements StorageBackend + MetaStore
                      multi-tenant auth / API / UI

  OSS appliance       store (embedded) + api + web
                      single-owner bootstrap, cookie auth, Topcoat console
```

**Isolation rule:** traits do not enforce tenancy. Every analytics call must
authorize `site_id` (and org membership) in the caller before using
`StorageBackend`. The appliance does this via `Principal` checks; SaaS should
do the same more strictly across many orgs.

## Deployment note

Self-host durability requires a **mounted data directory**. There is no
Postgres (or other remote) backend in this open-source tree.
