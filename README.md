# Stomatopod

<p align="center">
  <img src="crates/www/assets/mascot.png" alt="Stomatopod mascot - a teal and purple mantis shrimp" width="180" />
</p>

[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](./LICENSE)
[![Website](https://img.shields.io/badge/website-stoma.top-0d9488)](https://stoma.top)

**A self-hosted event and metrics platform you run yourself.**

Send events and metrics from apps, backends, scripts and devices over HTTP,
OpenTelemetry (OTLP/HTTP or gRPC) or CSV/NDJSON files, plus a cookieless web
tracker for websites. Query everything with SQL, chart it, and alert on it.
One binary, embedded storage on a local volume, no external database - built
for a small VPS or the same machine as the systems you measure.

**One org, many sources, you own the box.** AGPL-3.0 licensed.

[Website](https://stoma.top) · [Compare](https://stoma.top/compare) · [Deploy guide](./DEPLOY.md) · [Benchmarks](./BENCHMARKS.md)

<p align="center">
  <img src="docs/images/dashboard-overview.png" alt="Stomatopod dashboard overview with pageviews, top pages, and referrers" width="900" />
</p>

<p align="center">
  <img src="docs/images/funnels.png" alt="Funnel conversion steps in the Stomatopod dashboard" width="440" />
  &nbsp;
  <img src="docs/images/tracker-install.png" alt="Cookieless tracker install snippet on an empty site" width="440" />
</p>

## Quick start (Docker Compose)

```bash
export STOMATOPOD_AUTH__SECRET_KEY="$(openssl rand -hex 32)"
export STOMATOPOD_ADMIN_PASSWORD="$(openssl rand -base64 24)"
export STOMATOPOD_ADMIN_EMAIL=you@example.com

docker compose up -d
```

Open **http://localhost:8080**, sign in with the admin password you set, and
create a source. Send it events and metrics with its ingest key (see
[Sending events and metrics](#sending-events-and-metrics)), or, for a website,
paste the tracker snippet into your pages:

```html
<script defer src="https://your-host/tracker.js" data-site="YOUR_PUBLIC_KEY"></script>
```

Data lives in the `stomatopod_data` Docker volume (`/app/data` in the container).
Always keep that volume mounted - see [`DEPLOY.md`](./DEPLOY.md).

Image: `ghcr.io/kkir/stomatopod:latest` (rolling) or pin a release with `ghcr.io/kkir/stomatopod:v0.1.0`.
`:latest` moves with new publishes; a version tag such as `:v0.1.0` does not.

```bash
docker compose pull && docker compose up -d   # redeploy without losing data
# pin: image: ghcr.io/kkir/stomatopod:v0.1.0
```

## Features

- Ingest from any source: JSON events and metric points over HTTP, OpenTelemetry metrics (OTLP/HTTP and gRPC), CSV/NDJSON import
- Read-only SQL over each source's events and metrics, with 1-minute and 1-hour rollups and saved queries
- Alerts on a metric, an event count or any SQL value, to Slack, Telegram or a signed webhook; scheduled digests
- Console: sources, metric charts, SQL, events, plus traffic, funnels and campaigns for websites
- Cookieless browser tracker (`/tracker.js`) for web analytics
- REST API + OpenAPI (`/openapi.json`) and `stoma` CLI
- Embedded storage: SQLite metadata, WAL, Parquet partitions (**no Postgres/Redis**)
- Light footprint (sample: **~40 MiB RSS idle**; see [`BENCHMARKS.md`](./BENCHMARKS.md))

## Compared to common options

Short orientation for self-hosters who would otherwise run a metrics stack
next to a web analytics tool. Numbers and feature sets move, and each peer has
add-ons this table leaves out - verify current docs for peers.

| | **Stomatopod** | Prometheus + Grafana | Plausible CE / Umami |
|---|---|---|---|
| Events with properties | Yes | No (metrics only) | Web events |
| Metrics / time series | Yes, with rollups | Yes | No |
| How data arrives | Push: HTTP, OTLP, CSV/NDJSON, web tracker | Mostly pull (scrape) | Web tracker, event API |
| Query language | SQL | PromQL | Dashboard filters, API |
| Alerts | Built in (metric, event count, SQL) | Alertmanager or Grafana alerting | Not the focus |
| Process model | **Single binary, embedded storage** | Several services | App + database |
| License | AGPL-3.0 | Apache-2.0 / AGPL-3.0 | AGPL (Plausible CE) / MIT (Umami) |

Stomatopod keeps events and metrics in **one appliance**: one process, mount a
volume, co-host on a small box.

Longer operator notes (same table, first-boot env, when it fits):
[stoma.top/compare](https://stoma.top/compare).

## Binary (no Docker)

Published images are the main path. For a bare binary, build a release from
source (see Development below) or use the `server` artifact from
`mise run ui:bundle` / the Docker build. You still need a persistent data
directory and the same env vars:

```bash
export STOMATOPOD_AUTH__SECRET_KEY="$(openssl rand -hex 32)"
export STOMATOPOD_ADMIN_PASSWORD="$(openssl rand -base64 24)"
export STOMATOPOD_ADMIN_EMAIL=you@example.com
# point storage at a durable path
export STOMATOPOD_STORAGE__DATA_DIR=/var/lib/stomatopod
./stomatopod serve
```

Full platform notes (Fly, Railway, K8s, volumes, health probes):
[`DEPLOY.md`](./DEPLOY.md).

## API and CLI

After the appliance is up, humans and automation can use the same JSON API.

- OpenAPI: `GET /openapi.json` on your instance
- Human docs in the dashboard (and `/llms.txt` for agents)
- CLI: `stoma` (workspace package `stomatopod-cli`) for file import, metric series, SQL and saved queries, alerts, and web traffic

```bash
# example once you have a read API key from the dashboard
stoma --base-url https://analytics.example.com --token rk_… pageviews --site example.com
```

### Sending events and metrics

Besides the browser tracker, any source (a backend, a script, a device
gateway) can send data with a source **ingest key** (`sk_live_…`). Create a
non-web source with `POST /api/v1/sources` and `{"name": "...", "kind": "http"}`
(kinds: `web`, `http`, `otlp`, `file`).

```bash
# Metric points: name, value, optional timestamp (epoch s/ms/us or RFC 3339) and tags
curl -X POST https://analytics.example.com/api/v1/metrics \
  -H "Authorization: Bearer $INGEST_KEY" -H 'Content-Type: application/json' \
  -d '[{"name":"cpu.usage","value":0.42,"tags":{"host":"web-1"}}]'

# Events in batches of up to 1,000
curl -X POST https://analytics.example.com/api/v1/events \
  -H "Authorization: Bearer $INGEST_KEY" -H 'Content-Type: application/json' \
  -d '[{"name":"signup","properties":{"plan":"pro"}}]'

# Files: CSV (long `timestamp,name,value[,tags]` or wide `timestamp,<metric>,...`) or NDJSON
STOMATOPOD_INGEST_KEY=$INGEST_KEY stoma import metrics pump-7.csv --tag device:pump-7

# Read a metric back: 5-minute averages per host over the last day
stoma metrics series --site <source-id> --name cpu.usage --range 24h --bucket 5m --group-by host
```

**OpenTelemetry.** Any OTLP exporter or the OpenTelemetry Collector can send
metrics over OTLP/HTTP (protobuf or JSON, gzip or plain) or OTLP/gRPC, both
on the server's main port. Gauges and sums are stored as
points; histograms and summaries as `<name>.count`, `<name>.sum`, `.min`,
`.max` and per-quantile points. Data point attributes, plus `service.*`,
`host.name` and `deployment.environment`, become tags.

```bash
OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=https://analytics.example.com/v1/metrics
OTEL_EXPORTER_OTLP_METRICS_HEADERS="Authorization=Bearer $INGEST_KEY"
OTEL_EXPORTER_OTLP_METRICS_PROTOCOL=http/protobuf
```

gRPC works without TLS on the server port (HTTP/2 cleartext), for example
from a Collector next to it:

```yaml
exporters:
  otlp/stomatopod:
    endpoint: stomatopod:8080
    tls: { insecure: true }
    headers: { authorization: "Bearer ${env:INGEST_KEY}" }
```

Behind a TLS reverse proxy, gRPC needs the proxy to forward HTTP/2 (for
example `grpc_pass` in nginx or `h2c://` in Caddy); OTLP/HTTP works through
any proxy. Cumulative sums are stored as reported (running totals); add the
Collector's `cumulativetodelta` processor if you want per-interval values.

### Querying with SQL

Each source can be queried with read-only SQL ([DataFusion](https://datafusion.apache.org/user-guide/sql/)
dialect) over two tables that hold only that source's data: `metrics`
(`name`, `timestamp`, `value`, `tags` as JSON text) and `events` (`name`,
`timestamp`, `url`, `properties` as JSON text, browser, OS, country, ...).
`json_get_str(tags, 'host')` and the `->>` operator read JSON fields.
Metric rollups are there too: `metrics_1m` and `metrics_1h` hold one row per
series and bucket (`timestamp` is the bucket start) with `value_sum`,
`value_count`, `value_min` and `value_max`, so long ranges stay fast.
Queries are capped at 10,000 rows, 512 MB of memory and 30 seconds.

```bash
stoma sql --site <source-id> --format table \
  "SELECT date_trunc('hour', timestamp) AS hour, json_get_str(tags, 'host') AS host, avg(value)
   FROM metrics WHERE name = 'cpu.usage' GROUP BY 1, 2 ORDER BY 1"

# Save a query under a name, then run it from anywhere
stoma queries save --site <source-id> signups-by-plan \
  "SELECT properties->>'plan' AS plan, count(*) FROM events WHERE name = 'signup' GROUP BY 1"
stoma queries run --site <source-id> signups-by-plan --format csv
```

Charts, `stoma metrics series` and the series API read the rollups on their own
when the bucket is a whole number of minutes or hours. Set
`storage.metric_raw_retention_days` to drop raw points sooner than the
rollups (for example, raw for 14 days and hourly data for a year with
`retention_days = 365`).

Over HTTP: `POST /api/v1/sources/{id}/sql` with `{"sql": "...", "limit": 100}`,
and `GET|PUT|DELETE /api/v1/sources/{id}/queries/{name}` plus
`POST .../queries/{name}/run` for saved queries.

### Alerts

Alerts are checked every minute and go to every notification destination on
the source (Slack, Telegram or a signed webhook, set under Settings). Besides
the web traffic spike, drop and referrer alerts, any source can alert on:

- **A metric**: avg, sum, min, max or count of one metric over a window,
  optionally only for some tags, above or below a threshold.
- **An event count**: how many events (or events of one name) arrived in the
  window, above or below a threshold. "Fewer than 1 signup in an hour" is
  `--op below --threshold 1`.
- **A SQL value**: the first value a read-only query returns, so anything SQL
  can express can page you.

```bash
stoma alerts create --site <source-id> --type metric_threshold \
  --metric cpu.usage --agg max --tag host=web-1 --op above --threshold 90 --window 5
stoma alerts create --site <source-id> --type event_count \
  --event signup --op below --threshold 1 --window 60
stoma alerts preview --site <source-id> --type sql_value --op above --threshold 0 \
  --sql "SELECT count(*) FROM events WHERE name = 'error' AND timestamp > now() - INTERVAL '15 minutes'"
```

`preview` (`POST /api/v1/sites/{id}/analytics-alerts/preview`) measures the
condition now without saving it. An alert that fires stays quiet for an hour.

## Production checklist

1. Mount a **named volume or bind mount** at `/app/data` (or set `STOMATOPOD_STORAGE__DATA_DIR`).
2. Set a long random `STOMATOPOD_AUTH__SECRET_KEY`, a strong first-boot admin password, and `STOMATOPOD_ADMIN_EMAIL`.
3. Set `STOMATOPOD_BASE_URL` to your public URL when using share links or email digests.
4. Probe `GET /health` (liveness) and `GET /ready` (readiness).

Details and PaaS examples: [`DEPLOY.md`](./DEPLOY.md).

## Development

Contributors and local iteration from source.

### Prerequisites

1. Install [`mise`](https://mise.jdx.dev/getting-started.html).
2. Install toolchain versions from `mise.toml`:

```bash
mise install
```

### First-time setup

```bash
mise run config:init
```

Then set `auth.secret_key` in `stomatopod.toml`, or export:

```bash
export STOMATOPOD_AUTH__SECRET_KEY="replace-with-a-long-random-secret"
export STOMATOPOD_ADMIN_PASSWORD="$(openssl rand -base64 24)"
export STOMATOPOD_ADMIN_EMAIL=you@example.com
```

### Daily commands

```bash
mise run dev          # wasm client + server (dashboard + /api/v1)
mise run seed         # demo traffic into a running server
mise run bench:memory # release RSS + ingest RPS ladder
mise run check        # fmt + clippy + tests
mise run test         # Rust tests only
mise run e2e          # Playwright end-to-end tests
```

#### Seeding demo data

With `mise run dev` already running:

```bash
export STOMATOPOD_ADMIN_PASSWORD='your-admin-password'
mise run seed
```

Or without login: `STOMATOPOD_PUBLIC_KEY='pk_…' mise run seed`.

Knobs: `SEED_DAYS` / `--days` (default 30), `SEED_EVENTS` / `--events`
(default 2500), `STOMATOPOD_SERVER` / `--server` (default `http://localhost:8080`).

### Console (Topcoat)

The console at `/` is a server-rendered [Topcoat](https://github.com/tokio-rs/topcoat) app in
[`crates/app`](./crates/app), styled with Tailwind CSS v4 and Topcoat UI
components, and mounted by the same server behind the same login. It works
without client-side JavaScript: every view is a URL. Pages: sources, and per
source an overview (for websites, traffic with ranges, comparison, filters and
breakdowns), metric charts, a SQL explorer with saved queries, recent events,
funnels, campaigns, alerts, API keys and settings; plus organization keys,
password change and docs. Pages call the JSON API in-process, so validation
lives in one place.

```bash
mise run dev          # server on :8080, console at /
```

Charts are SVG rendered on the server. The one interactive piece, the chart
readout (arrow keys or pointer), is a web component built with
[UI SDK](https://ui-sdk.dev) in [`crates/app/web`](./crates/app/web) and
committed as a bundle, so building the server needs no Node.

```bash
cargo build -p stomatopod-web           # Tailwind runs in the app's build script
stomatopod bundle-assets --out assets   # write the console's CSS/JS next to a release binary
cd crates/app/web && npm ci && npm test && npm run build   # after editing the web component
```

At startup the server loads console assets from `STOMATOPOD_CONSOLE_ASSETS`,
then `assets/` beside the binary, then bundles them into
`<data_dir>/.console-assets` (which works in a source checkout). The Docker image
sets `STOMATOPOD_CONSOLE_ASSETS`.

### Marketing site

Public site in [`crates/www`](./crates/www), shared design system in
[`crates/ui`](./crates/ui). Deployed to GitHub Pages (see `.github/workflows/pages.yml`).

```bash
mise run www:serve
mise run www:bundle
```

### Workspace crates

| Crate | Path | Role |
|-------|------|------|
| `stomatopod-core` | `crates/core` | Domain, traits, config |
| `stomatopod-store` | `crates/store` | Embedded analytics storage |
| `stomatopod-ingest` | `crates/ingest` | Event ingest pipeline |
| `stomatopod-alerts` | `crates/alerts` | Alert evaluation and delivery |
| `stomatopod-api` | `crates/api` | REST API (no UI) |
| `stomatopod-app` | `crates/app` | Topcoat console at `/` |
| `stomatopod-ui` | `crates/ui` | Marketing-site design system |
| `stomatopod-web` | `crates/web` | Server binary (API + console) |
| `stomatopod-www` | `crates/www` | Marketing site (SSG) |
| `stomatopod-cli` | `bin/stoma` | `stoma` query CLI |

Architecture and crate boundaries: [`ARCHITECTURE.md`](./ARCHITECTURE.md).

## Contributing

See [`CONTRIBUTING.md`](./CONTRIBUTING.md) and [`SECURITY.md`](./SECURITY.md).

## License

[AGPL-3.0-only](./LICENSE) - Copyright (c) 2026 Kirill Kayer.

Stomatopod is open core: this repository is AGPL-3.0. Commercial features
(SSO, fine-grained roles, audit log, scale-out) ship separately under a
commercial license.
