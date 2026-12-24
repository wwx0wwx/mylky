# OneimgPro

OneimgPro is a Rust-first image hosting service based on the Lsky Pro 2.5.2 API and data model.

The implementation follows `docs/rust-rewrite-plan.md`:

- Version 1: Rust core + PHP UI shell + existing public theme.
- Version 2: Vue 3/TypeScript admin, Nuxt 3 public site, no PHP runtime.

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

## Quick start

```bash
cargo run -p oneimg-core
```

Default bind address: `127.0.0.1:18090`.

```bash
curl http://127.0.0.1:18090/health
```

The first registered user becomes the administrator. The default license mode is local and accepts any key.

## API

- `/api/v2/*` compatibility API
- `/api/v3/*` new frontend API
- `/internal/v1/admin/*` PHP UI shell and admin API
- `/uploads/*` local file serving

## Release policy

Every completed feature slice is committed, tagged and published as a GitHub release. Release notes are kept in `CHANGELOG.md`.

