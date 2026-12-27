# OneimgPro

OneimgPro is a Rust-first image hosting service based on the Lsky Pro 2.5.2 API and data model.

The current stability-hardening release candidate is v2.7.0 (LTS candidate). The runtime version is
derived from the Cargo workspace package version so health checks and release
tags cannot silently drift apart.

The implementation follows `docs/rust-rewrite-plan.md`:

- Version 1: Rust core + PHP UI shell + existing public theme.
- Version 2: Vue 3/TypeScript admin, Nuxt 3 public site, no PHP runtime.

Version 2 production topology uses `deploy/docker-compose.v2.yml` and contains only the Rust core, Vue admin, Nuxt public site and Redis. The PHP shell remains in `apps/php-ui` as the version 1 reference and is not part of the version 2 deployment.

## Repository layout

```text
crates/core        Rust Axum service
apps/php-ui        PHP UI shell for version 1
apps/admin         Vue 3 + TypeScript admin
apps/public        Nuxt 3 public site
contracts          API route matrix and OpenAPI
deploy             Docker, Nginx and systemd examples
docs               engineering plan and release notes
```

The implementation status and acceptance evidence for every module are tracked in
`docs/feature-matrix.md`. Golden response fixtures live in `contracts/fixtures/`.
Run `scripts/contract-test.sh` against a test instance to verify the frozen public
contract; set `ONEIMG_PHP_BASE` to also compare selected PHP and Rust responses.
Run `node scripts/generate-openapi.mjs` after changing `contracts/routes.csv` to
regenerate the OpenAPI YAML and JSON documents. The JSON contract is also served
at `/api/v2/openapi.json` and `/api/v3/openapi.json`.

## Quick start

```bash
cargo run -p oneimg-core
```

Default bind address: `127.0.0.1:18090`.

```bash
curl http://127.0.0.1:18090/health
```

The first registered user becomes the administrator. The default license mode is local and accepts any key.

## Database

SQLite is the default:

```bash
ONEIMG_DATABASE_URL=sqlite://data/oneimg.db
```

MySQL 8.0+ and MariaDB 10.6+ use the same Rust service and the MySQL migration set:

```bash
ONEIMG_DATABASE_URL='mysql://oneimg:password@127.0.0.1:3306/oneimg'
```

The service selects the SQLite or MySQL migration directory from the URL scheme.

For a local Oracle MySQL 8 stack, layer the MySQL override on the v2 Compose
file and set both database passwords:

```bash
export ONEIMG_MYSQL_PASSWORD='replace-me'
export ONEIMG_MYSQL_ROOT_PASSWORD='replace-me-too'
docker compose -f deploy/docker-compose.v2.yml -f deploy/docker-compose.mysql.yml up -d --build
```

The override publishes MySQL only on `127.0.0.1`; keep it private and use a
separate backup/restore procedure for production data.

## Browser authentication

Login sets an HttpOnly `oneimg_session` cookie and a readable `oneimg_csrf`
cookie. Cookie-authenticated POST/PUT/PATCH/DELETE requests must send the CSRF
cookie value in `x-csrf-token`. Bearer Token clients do not require CSRF.
Cross-origin browser clients must be listed in `ONEIMG_CORS_ORIGINS` as a
comma-separated list of exact origins (for example
`http://localhost:3000`). Wildcards are not used because credentialed CORS
requires an explicit origin.

API and internal endpoints are rate limited per client IP. The default is 600
requests per minute; set `ONEIMG_RATE_LIMIT_PER_MINUTE` to change it, or `0` to
disable limiting. Forwarding headers are ignored unless the immediate peer is
listed in `ONEIMG_TRUSTED_PROXIES` (a comma-separated list of proxy IP
addresses). Only trusted proxies may supply `X-Forwarded-For` or `X-Real-IP`.

## Queue

Set `ONEIMG_REDIS_URL` to publish job IDs to the `lsky:queue:jobs` Redis Stream:

```bash
ONEIMG_REDIS_URL=redis://127.0.0.1:6379/0
```

The database job table remains the durable source of truth. If Redis is not
configured or is temporarily unavailable, the Rust worker continues database polling.

## Scheduler

`oneimg-scheduler` is a separate Rust process for periodic cleanup:

```bash
ONEIMG_DATABASE_URL=sqlite://data/oneimg.db oneimg-scheduler
```

It removes expired shares, verification codes and album grants plus old
completed/failed jobs.
Both Compose files run it as the `scheduler` service, and
`deploy/systemd/oneimg-scheduler.service` provides a systemd unit.

## Storage

The default storage driver is local:

```bash
ONEIMG_STORAGE_DRIVER=local
ONEIMG_UPLOAD_DIR=./data/uploads
```

Set `ONEIMG_STORAGE_DRIVER=s3` and provide the S3-compatible endpoint and credentials:

```bash
ONEIMG_STORAGE_DRIVER=s3
ONEIMG_S3_BUCKET=oneimg
ONEIMG_S3_REGION=us-east-1
ONEIMG_S3_ENDPOINT=https://s3.example.com
ONEIMG_S3_ACCESS_KEY_ID=...
ONEIMG_S3_SECRET_ACCESS_KEY=...
```

Public `/uploads/*` reads go through the configured storage backend, so local,
S3 and other Storage implementations use the same URL contract.
See `docs/storage-drivers.md` for the complete driver environment matrix.

## AI drivers

Create an enabled AI driver through `/internal/v1/admin/ai-drivers`. The worker supports `mock` and OpenAI-compatible providers:

```json
{
  "name": "OpenAI compatible",
  "driver": "openai",
  "config": {
    "endpoint": "https://api.example.com/v1",
    "api_key": "...",
    "model": "gpt-4o-mini"
  }
}
```

## Payment drivers

Create payment drivers through `/internal/v1/admin/payment-drivers`. `mock` completes locally; `http` posts the order to `checkout_url` and expects a JSON `transaction_id` response.
See `docs/payment-drivers.md` for Stripe and generic HTTP adapter details.

## Mail drivers

Create mail drivers through `/internal/v1/admin/mail-drivers`. `http` posts `to`, `subject` and `text` to the configured `endpoint`. Without an HTTP driver, verification codes remain available in the local response.

## SMS drivers

Create SMS drivers through `/internal/v1/admin/sms-drivers`. `http` posts `to` and `text` to the configured `endpoint`. Without an HTTP driver, SMS codes remain available in the local response.

## API

- `/api/v2/*` compatibility API
- `/api/v3/*` new frontend API
- `/internal/v1/admin/*` PHP UI shell and admin API
- `/uploads/*` local file serving

## Release policy

Every completed feature slice is committed, tagged and published as a GitHub release. Release notes are kept in `CHANGELOG.md`.

## License

OneimgPro is released under the MIT License. See `LICENSE`.

Deployment, backup, restore, upgrade and rollback procedures are in
`docs/operations.md`. API entry points are summarized in `docs/api.md`.
Test commands and the Playwright framework are documented in `tests/README.md`.
The stage-by-stage acceptance record is in `docs/acceptance-report.md`.

