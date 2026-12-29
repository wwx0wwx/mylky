# Changelog

## v0.1.0

- Bootstrap the Rust workspace.
- Add the initial API contract and engineering plan.
- Add health, license and service metadata endpoints.

## v0.2.0

- Add local license mode, install flow, users, tokens and settings.
- Add the PHP UI shell.

## v0.3.0

- Add photo upload, albums, shares and local file serving.
- Add image dimensions and generated thumbnails.
- Add job records, AI task records, photo export records, themes, plans and orders.

## v0.4.0

- Add the Rust background worker.
- Complete AI task records.
- Build downloadable ZIP exports from user photos.

## v0.5.0

- Add album detail, album deletion and album photo listing.
- Add share listing, detail and deletion.
- Add user statistics and admin user/photo/order lists.

## v0.6.0

- Add notices and pages.
- Add feedback and ticket workflows.
- Add photo likes and reports.

## v0.7.0

- Add order payment records and idempotent payment completion.
- Add order payment history.

## v0.8.0

- Add user notifications and read state.
- Add admin notification delivery.
- Add local upgrade status and probe jobs.

## v0.9.0

- Add photo rename and album assignment.
- Add album rename.

## v0.10.0

- Add image resize and PNG/JPEG/WebP conversion.
- Processed images create a new photo record with a thumbnail.

## v0.11.0

- Add photo list pagination.
- Add album filtering and filename search.

## v0.12.0

- Add profile name and email updates.
- Add authenticated password changes.

## v0.13.0

- Add admin job list.
- Add failed job retry.

## v0.14.0

- Add storage driver configuration records.
- Add AI driver configuration records.

## v0.15.0

- Add admin theme listing and deletion.

## v0.16.0

- Add theme export and import endpoints.
- Add upgrade download jobs and local upgrade manifests.

## v0.17.0

- Add admin ticket, feedback and report lists.
- Allow administrators to reply to tickets.

## v0.18.0

- Add OpenDAL storage abstraction.
- Add local filesystem and S3-compatible storage drivers.
- Route uploads, thumbnails, image processing, deletes, exports and worker files through the storage layer.

## v0.19.0

- Add OpenAI-compatible AI provider execution in the worker.
- Keep Mock AI driver support when no remote provider is configured.

## v0.20.0

- Add payment driver configuration records.
- Add generic HTTP payment provider execution for order checkout.

## v0.21.0

- Add authenticated upgrade manifest download.

## v0.22.0

- Add verification code records.
- Add password reset with expiring one-time codes.

## v0.23.0

- Add mail driver configuration records.
- Send verification codes through an HTTP mail gateway when configured.

## v0.24.0

- Add SMS driver configuration records.
- Add SMS verification code generation and HTTP SMS gateway delivery.

## v0.25.0

- Add external payment callback endpoint.
- Complete orders idempotently from provider transaction IDs.

## v0.26.0

- Add user group records and group assignment.
- Add user capacity records and user-facing group/capacity endpoints.

## v0.27.0

- Enforce user capacity during uploads and processed image creation.
- Release capacity when photos are deleted.
- Add admin capacity assignment endpoint.

## v0.28.0

- Apply purchased plan capacity and duration after order payment.
- Expose capacity expiry through the user capacity endpoint.

## v0.29.0

- Extend an active plan expiry when renewing instead of overwriting it.
- Keep the larger capacity when a renewal plan is smaller.

## v0.30.0

- Add public exploration endpoints for photos, users and albums.

## v0.31.0

- Add public photo like counts.
- Add current-user liked state.

## v0.32.0

- Add admin status updates for tickets, feedback and reports.

## v0.33.0

- Add user token listing, creation and revocation.

## v0.34.0

- Add admin user role updates for `admin` and `user`.

## v0.35.0

- Add tag records and photo-tag associations.
- Add photo tag add/list/remove and public tag listing endpoints.

## v0.36.0

- Add tag filtering to the photo list API.

## v0.37.0

- Add admin tag listing and deletion.

## v0.38.0

- Add installation status endpoint for installers and frontends.

## v0.39.0

- Add database readiness endpoint for container and reverse-proxy probes.

## v0.40.0

- Add delayed photo auto-delete jobs.
- Delete database rows, stored files and capacity usage when the timer expires.

## v0.41.0

- Add photo scan task records and endpoints.
- Complete scan tasks through the Rust worker.

## v0.42.0

- Add scan driver configuration records.
- Support Mock and HTTP scan providers in the worker.

## v0.43.0

- Add admin lists for AI tasks, scan tasks and photo exports.

## v0.44.0

- Add admin plan listing and deletion.

## v0.45.0

- Add admin plan updates for name, price, capacity and duration.

## v0.46.0

- Add coupon records and admin coupon management.
- Apply coupon discounts when creating orders.

## v0.47.0

- Add coupon maximum-use limits and usage counters.
- Reject coupon use after its configured limit is reached.

## v0.48.0

- Add per-user coupon usage limits.
- Record coupon redemptions against orders and users.

## v0.49.0

- Add admin coupon redemption history endpoint.

## v0.50.0

- Add admin order detail and status update.
- Apply plan capacity when an administrator marks an order paid.

## v0.51.0

- Add admin payment lists and per-order payment history.

## v0.52.0

- Add admin user detail with groups and capacity.

## v0.53.0

- Add admin photo detail and deletion endpoints.

## v0.54.0

- Add admin album list, detail and deletion endpoints.

## v0.55.0

- Add admin share list and deletion endpoints.

## v0.56.0

- Add admin notice and page list/delete endpoints.

## v0.57.0

- Add admin notification listing and deletion.

## v0.58.0

- Add admin deletion for tickets, feedback and reports.

## v0.59.0

- Add administrator user deletion.
- Clean up user photos, stored files and related records.

## v0.60.0

- Add group editing and deletion.
- Add removal of a group from a user.

## v0.61.0

- Add admin capacity listing.

## v0.62.0

- Add mark-all-notifications-read endpoint.

## v0.63.0

- Add unread notification count endpoint.

## v0.64.0

- Add deletion of a user's own notifications.

## v0.65.0

- Add export retry and deletion endpoints.
- Make export worker completion idempotent when the export was already deleted.

## v0.66.0

- Add admin retry endpoints for AI tasks and scan tasks.

## v0.67.0

- Add administrator download for any completed photo export.

## v0.68.0

- Add admin detail endpoints for AI tasks and scan tasks.

## v0.69.0

- Add admin export detail endpoint.

## v0.70.0

- Add admin job detail endpoint.

## v0.71.0

- Add payment driver update and deletion endpoints.

## v0.72.0

- Add update and deletion endpoints for mail, SMS and scan drivers.

## v0.73.0

- Add storage driver and AI driver update/delete endpoints.

## v0.74.0

- Add detailed admin statistics for users, photos, orders, revenue and jobs.

## v0.75.0

- Add admin group detail endpoint.

## v0.76.0

- Add admin plan and coupon detail endpoints.

## v0.77.0

- Add cancellation for pending orders.

## v0.78.0

- Add administrator cancellation for pending orders.

## v0.79.0

- Add administrator refunds for paid orders.
- Mark related payment records as refunded.

## v0.80.0

- Add user order detail endpoint with ownership checks.

## v0.81.0

- Add admin user group and capacity detail endpoints.

## v0.82.0

- Add admin user listing for a group.

## v0.83.0

- Add public plan detail endpoint.

## v0.84.0

- Add public detail endpoints for themes, notices and pages.

## v0.85.0

- Add public user profile and album detail/photo endpoints.

## v0.86.0

- Add public photo detail and file endpoints.

## v0.87.0

- Add public user photo and album lists.

## v0.88.0

- Add public photo thumbnail endpoint.

## v0.89.0

- Add pagination and filename search to public photo exploration.

## v0.90.0

- Add pagination and name search to public user and album exploration.

## v0.91.0

- Add pagination and filename search to the admin photo list.

## v0.92.0

- Add pagination and name/email search to the admin user list.

## v0.93.0

- Add pagination and name search to the admin album list.

## v0.94.0

- Add pagination and status filtering to the admin order list.

## v0.95.0

- Add pagination and status filtering to the user order list.

## v0.96.0

- Add pagination and transaction search to the admin payment list.

## v0.97.0

- Add pagination, status filtering and kind filtering to the admin job list.

## v0.98.0

- Add pagination, status filtering and kind filtering to the user job list.

## v0.99.0

- Add pagination, status filtering and kind filtering to user/admin AI task lists.

## v0.100.0

- Add pagination and status filtering to user/admin scan task lists.

## v0.101.0

- Add pagination and status filtering to user/admin export lists.

## v0.102.0

- Add authenticated user detail endpoints for photos, tasks, exports, notifications and tokens.

## v0.103.0

- Add photo-scoped AI task, scan task, share and like list endpoints.

## v0.104.0

- Add legacy 2.5.2 compatibility aliases for installation, config, permissions, profile and exploration routes.

## v0.105.0

- Add album password set/clear and public unlock endpoints.

## v0.106.0

- Add batch add/remove photo endpoints for albums.

## v0.107.0

- Add album tag attach/detach endpoints.

## v0.108.0

- Add batch photo deletion with storage and capacity cleanup.

## v0.109.0

- Add anonymous exploration photo reporting.

## v0.110.0

- Add generic OAuth provider management and account bind/login endpoints.

## v0.111.0

- Add legacy payment callback path compatibility.

## v0.112.0

- Add admin OAuth provider detail endpoint.

## v0.113.0

- Add single-segment legacy payment callback compatibility.

## v0.114.0

- Add user background, language and theme settings endpoints.

## v0.115.0

- Add dedicated user background set/clear endpoints.

## v0.116.0

- Add user phone and email binding endpoints.

## v0.117.0

- Add ticket reply listing, reply alias and user ticket close endpoints.

## v0.118.0

- Add user ticket detail endpoint with ownership checks.

## v0.119.0

- Require the album password when listing photos from a password-protected public album.
- Return clear errors for missing and incorrect album passwords.

## v0.120.0

- Add the legacy `/api/v1` strategy, temporary token, upload, image, album and profile endpoints.
- Return legacy-compatible success envelopes and image link metadata.

## v0.121.0

- Add legacy public license, QR code, captcha, statistics and uploader-group endpoints.
- Add mail/SMS verification and password-reset compatibility aliases.

## v0.122.0

- Add the legacy public upload endpoint with optional authentication.
- Attribute anonymous uploads to a non-administrator guest account.
- Preserve authenticated upload ownership and installation state.

## v0.123.0

- Add share photo listing, reporting, liking and unliking endpoints.
- Add explored user and album reporting plus album like/unlike endpoints.
- Resolve explored users by either ID or username.

## v0.124.0

- Add legacy batch photo update, rehandle and rehandle-status endpoints.
- Add expiring private photo URLs.
- Add legacy photo tag attach and remove endpoints.

## v0.125.0

- Add legacy AI enhance, tag and description task endpoints.
- Add the public AI driver list without exposing provider configuration secrets.

## v0.126.0

- Add user group leave and user capacity removal endpoints.
- Add share expiration updates, own-ticket deletion and own-order deletion.
- Add order price preview with coupon discounts and the legacy PUT cancel alias.

## v0.127.0

- Add the complete OneimgPro feature matrix and stage acceptance evidence.
- Add golden contract fixtures for authentication, uploads, album passwords and payment callbacks.
- Add the PHP/Rust dual-run contract check script.

## v0.128.0

- Generate the complete OpenAPI document from the route matrix.
- Cover every implemented path and operation in OpenAPI.
- Add CI drift checks for OpenAPI and shell scripts.

## v0.129.0

- Expand the Vue admin with user, photo, album, order, ticket and task resource views.
- Add admin resource loading and deletion actions.
- Keep the existing upload, album and image overview workflow.

## v0.130.0

- Add Nuxt login, registration and upload pages.
- Add explore, album list, album detail and image detail pages with SSR metadata.
- Add responsive public navigation and image previews.

## v0.131.0

- Add SQLx Any database support for SQLite and MySQL/MariaDB.
- Add a MySQL-compatible migration set and dialect-aware upserts, inserts and capacity updates.
- Add MariaDB integration coverage to CI.

## v0.132.0

- Serve public `/uploads/*` files through the configured Storage backend.
- Keep local and S3 public image URLs on the same contract.

## v0.133.0

- Publish queued job IDs to the `lsky:queue:jobs` Redis Stream when Redis is configured.
- Keep database polling as the durable fallback when Redis is unavailable.
- Wire Redis into both deployment Compose files.

## v0.134.0

- Add the independent Rust `oneimg-scheduler` process.
- Clean expired shares, expired verification codes and old terminal jobs.
- Add scheduler services to both Compose files and a systemd unit.

## v0.135.0

- Add double-submit CSRF validation for cookie-authenticated write requests.
- Keep Bearer Token clients free of CSRF requirements.
- Send the CSRF header from Vue admin and Nuxt mutation requests.

## v0.136.0

- Add OpenDAL storage branches for OSS, COS, Upyun, FTP, SFTP and WebDAV.
- Add S3-compatible Qiniu and DogeCloud configuration branches.
- Document every storage driver and its environment variables.

## v0.137.0

- Generalize payment checkout adapters beyond the `http` driver name.
- Add Stripe form encoding and common transaction-id response fields.
- Document generic HTTP and Stripe payment driver configuration.

## v0.138.0

- Generate a JSON OpenAPI document alongside the YAML contract.
- Serve the contract at `/api/v2/openapi.json` and `/api/v3/openapi.json`.
- Add JSON contract drift checking to CI.

## v0.139.0

- Add the production operations manual for deployment, backup, restore, upgrade and rollback.
- Document queue, scheduler, health checks and object-storage recovery.
- Add the API entry-point and authentication guide.

## v0.140.0

- Add the Playwright E2E framework for admin and public-site smoke tests.
- Add integration, CSRF security and performance smoke scripts.
- Document all test suites and execution commands.

## v0.141.0

- Add the final stage 0–9 acceptance report with concrete verification evidence.
- Record all real database, object storage, Redis, scheduler and security checks.

## v1.0.0

- First version: Rust core and PHP UI shell.

## v1.1.0

- PHP UI shell shows user statistics, albums and thumbnails.
- PHP UI shell can create photo share links.

## v2.0.0

- Second version: Vue admin and Nuxt public site.

## v2.1.0

- Vue admin shows user statistics and album list.

## v2.2.0

- Add production Dockerfiles for Rust core, Vue admin and Nuxt public site.
- Expand Docker Compose to run core, admin, public site and Redis.

## v2.3.0

- Add a version 2 production Compose file without PHP.
- Add a cutover smoke-check script for core, admin and public site.

## v2.4.0

- Consolidate the final second-version release on the current main branch.
- Include the complete Rust backend, Vue admin, Nuxt public site and PHP-free Compose topology.
- Include final acceptance, operations, API, storage, payment and test documentation.

## v2.4.1

- Fix clean Rust image builds by copying the OpenAPI contracts.
- Align the Rust runtime image with the Debian trixie build toolchain.
- Pin pnpm 9 for reproducible Vue and Nuxt image builds.
- Add Nuxt runtime API-base configuration and configurable public base URL in Compose.
- Accept AcoFork-compatible share and ticket request fields.
- Add the AcoFork V2.2.3 comparison and third-party integration report.

## v2.4.2

- Report the runtime version from the health endpoint.

## v2.4.3

- Verify payment callbacks with HMAC-SHA256 signatures.
- Send multimodal image data to OpenAI-compatible AI providers.
- Stream ZIP exports and use multipart uploads for remote storage.
- Add album password input and unlock feedback to the Nuxt album page.
- Normalize API `Accept` headers for AcoFork compatibility.

## v2.5.0

- Replace wildcard CORS with a credentialed origin allowlist.
- Enforce album passwords across public lists, photo metadata, files, thumbnails, and upload paths.
- Add the production admin Nginx reverse proxy with SPA fallback and 64 MB uploads.
- Refresh the OneimgPro brand with the supplied SVG logo and favicons across public, admin, and PHP UI.
- Add CORS, album authorization, reverse proxy, and real-browser regression coverage.

## v2.5.1

- Apply the documented 64 MB request-body limit to all multipart upload routes.
- Add a 2 MB multipart upload regression test.

## v2.6.0

- Add pagination to public exploration and admin photo lists.
- Keep admin sessions active when a data request fails.
- Separate Nuxt SSR and browser API base addresses.
- Reject non-image uploads and generate image thumbnails consistently.
- Add configurable per-client API rate limiting with 429 responses and headers.
- Wait for Redis health in Compose before starting the core service.
- Add frontend lockfiles, MIT license, SSR regression coverage, and browser E2E CI.

## v2.7.0 (LTS stability-hardening candidate)

- Persist scheduled work with leases, heartbeat fencing, restart recovery, and durable object-cleanup retries instead of sleeping inside the worker.
- Compensate failed uploads and photo deletion across files, database rows, and capacity accounting; preserve site settings across restarts.
- Restrict forwarding-header trust to explicit proxies and move album credentials from URLs to short-lived `X-Album-Grant` headers with expiry cleanup.
- Make payment checkout avoid holding database locks during provider I/O and harden album unlock transaction isolation.
- Sanitize and deduplicate ZIP entries, offload remote ZIP compression, and add remote I/O deadlines.
- Add backup, scratch restore, upgrade, rollback, monitoring, and Oracle MySQL 8 Compose verification.
- Derive runtime and OpenAPI versions from the Cargo workspace release version.
- Retry concurrent core/scheduler migrations and verify upgrades from the previous schema.
- Initialize missing capacity rows from existing photo usage and add fault-injection flow coverage.

## v2.7.1

- Serialize SQLite write transactions with `BEGIN IMMEDIATE`, enable WAL and a 15-second busy
  timeout, and retry worker jobs that encounter transient database lock/deadlock errors.
- Preserve enough job and worker-log context in stability failures and add an eight-way SQLite
  contention regression to CI.

## v2.7.2

- Recover interrupted uploads on startup and release capacity without leaving unreferenced files.
- Keep export job and user-visible export statuses consistent on failure, with retryable errors.
- Remove descendant export archives when deleting a user.
- Add SQLite and MySQL indexes for direct photo and thumbnail lookups.
- Verify backup manifests, restored originals, sizes, and SHA-256 hashes during recovery.
- Add a recoverable photo trash with confirmation prompts, restore, and permanent deletion.
- Expose share preservation while photos are in trash and backfill legacy failed exports.

## v2.7.3

- Read every orphan-cleanup object reference in one SQL statement so a concurrent photo restore
  is observed consistently across the library and trash tables.
- Add a SQLite WAL concurrency regression test that restores an old photo while cleanup is
  scanning a 40,000-photo library and verifies both original and thumbnail files are retained.

## v2.7.4

- Make a due auto-delete job permanently remove a photo from the recycle bin, including its
  shares, capacity usage, original file, and thumbnail, so a later restore cannot revive it.
- Add stable MySQL lock ordering and a post-wait recycle-bin recheck for concurrent moves and
  auto-delete deadlines.
- Return the recycle-bin total and add admin previous/next pagination so every item beyond the
  first 50 remains reachable.

## v2.7.5

- Return the admin recycle bin to the last valid page after restoring or permanently deleting
  the only item on the final page.
- Order recycle-bin pages by deletion time and photo ID so MySQL rows deleted in the same
  second are neither duplicated nor skipped across pages.
- Decode referenced orphan-cleanup paths strictly as UTF-8 on MySQL so aged orphan files are
  removed instead of the cleanup scan aborting on a BLOB result.
- Retry transient MySQL deadlocks when moving a photo into the recycle bin and recover legacy
  completed auto-delete jobs whose photo still exists.
- Extend MySQL 8 Compose coverage for stable pagination, legacy auto-delete recovery, orphan
  cleanup, and concurrent move/restore deadlines.

## v2.7.6

- Move legacy auto-delete repair out of per-tick queue preparation into a startup and
  10-second recovery loop, and push photo existence filtering into one SQL statement so idle
  CPU no longer scales with completed deletion history.
- Recover overdue completed auto-delete jobs before the scheduler prunes terminal jobs older
  than 30 days, including when the scheduler starts before the core.
- Add regression coverage for retention pruning, malformed historical payloads, and the
  scheduler-first MySQL recovery order.
