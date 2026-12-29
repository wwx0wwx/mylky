#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

PROJECT="oneimg-mysql-test-$$"
TMP_DIR="$(mktemp -d)"
export ONEIMG_CORE_PORT="${ONEIMG_CORE_PORT:-18090}"
BASE="http://127.0.0.1:$ONEIMG_CORE_PORT"
export ONEIMG_PUBLIC_BASE_URL="$BASE"
SCRATCH_NAME="oneimg_restore_scratch"
export ONEIMG_MYSQL_PASSWORD="oneimg-test-$$"
export ONEIMG_MYSQL_ROOT_PASSWORD="oneimg-root-test-$$"
export ONEIMG_MYSQL_PORT="${ONEIMG_MYSQL_PORT:-13306}"
export ONEIMG_MYSQL_IMAGE="${ONEIMG_MYSQL_IMAGE:-mysql:8.4}"

COMPOSE=(
    docker compose --project-name "$PROJECT"
    -f "$ROOT/deploy/docker-compose.v2.yml"
    -f "$ROOT/deploy/docker-compose.mysql.yml"
)

cleanup() {
    local status=$?
    trap - EXIT
    set +e
    "${COMPOSE[@]}" down --volumes --remove-orphans >/dev/null 2>&1
    rm -rf -- "$TMP_DIR"
    exit "$status"
}
trap cleanup EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

mysql_root() {
    "${COMPOSE[@]}" exec -T mysql mysql --batch --skip-column-names \
        -uroot -p"$ONEIMG_MYSQL_ROOT_PASSWORD" "$@"
}

copy_uploads() {
    local destination="$1"
    mkdir -p "$destination"
    "${COMPOSE[@]}" cp core:/data/uploads/. "$destination/"
}

for command in docker curl jq python3 mysql mysqldump; do
    command -v "$command" >/dev/null 2>&1 || fail "required command not found: $command"
done

"${COMPOSE[@]}" config --quiet
read -r -a services <<< "${ONEIMG_COMPOSE_SERVICES:-mysql redis core scheduler}"
"${COMPOSE[@]}" up -d --build "${services[@]}"

ready=0
for attempt in $(seq 1 150); do
    if curl -fsS --max-time 2 "$BASE/ready" 2>/dev/null |
        jq -e '.ready == true' >/dev/null 2>&1; then
        ready=1
        break
    fi
    sleep 2
done
if [[ "$ready" != 1 ]]; then
    "${COMPOSE[@]}" logs --no-color core scheduler mysql >&2 || true
    fail "Compose stack did not become ready"
fi

EXPECTED_VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
curl -fsS "$BASE/health" | jq -e --arg version "$EXPECTED_VERSION" \
    '.status == "ok" and .version == $version' >/dev/null ||
    fail "health version does not match the workspace release"

MYSQL_VERSION="$(mysql_root -e 'SELECT VERSION()')"
[[ "$MYSQL_VERSION" == 8.* ]] || fail "expected Oracle MySQL 8, got $MYSQL_VERSION"
printf 'Oracle MySQL version: %s\n' "$MYSQL_VERSION"

REGISTER="$(curl -fsS -H 'Content-Type: application/json' \
    -d "{\"name\":\"Compose Invalid Upload\",\"email\":\"$PROJECT@example.com\",\"password\":\"password123\"}" \
    "$BASE/api/v2/auth/register")"
TOKEN="$(jq -r '.token // empty' <<< "$REGISTER")"
[[ -n "$TOKEN" ]] || fail "registration did not return a token"
printf 'not an image' > "$TMP_DIR/not-image.txt"
copy_uploads "$TMP_DIR/before-invalid"
INVALID_STATUS="$(curl -sS -o "$TMP_DIR/invalid.json" -w '%{http_code}' \
    -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/not-image.txt;type=text/plain;filename=not-image.txt" \
    "$BASE/api/v2/user/photos/upload")"
[[ "$INVALID_STATUS" == 400 ]] || fail "invalid upload returned HTTP $INVALID_STATUS"
copy_uploads "$TMP_DIR/after-invalid"
find "$TMP_DIR/before-invalid" -type f -printf '%P\n' | sort > "$TMP_DIR/before.files"
find "$TMP_DIR/after-invalid" -type f -printf '%P\n' | sort > "$TMP_DIR/after.files"
diff -u "$TMP_DIR/before.files" "$TMP_DIR/after.files" ||
    fail "invalid upload left a file on disk"

ONEIMG_BASE="$BASE" tests/security/album-password.sh
ONEIMG_BASE="$BASE" tests/integration/upload-size.sh

mysql_root oneimg -e \
    "UPDATE users SET role = 'admin' WHERE email = '$PROJECT@example.com'"
USER_ID="$(mysql_root oneimg -e \
    "SELECT id FROM users WHERE email = '$PROJECT@example.com'" | tr -d '\r')"
[[ -n "$USER_ID" ]] || fail "registered Compose user was not found"
printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC' |
    base64 -d > "$TMP_DIR/tiny.png"
AUTO_UPLOAD="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/tiny.png;type=image/png;filename=auto-delete.png" \
    "$BASE/api/v2/user/photos/upload")"
AUTO_PHOTO_ID="$(jq -r '.id // empty' <<<"$AUTO_UPLOAD")"
[[ -n "$AUTO_PHOTO_ID" ]] || fail "auto-delete regression upload returned no id"
AUTO_SCHEDULE="$(curl -fsS -X POST -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' -d '{"after_seconds":1}' \
    "$BASE/api/v2/user/photos/$AUTO_PHOTO_ID/auto-delete")"
AUTO_JOB_ID="$(jq -r '.job_id // empty' <<<"$AUTO_SCHEDULE")"
[[ -n "$AUTO_JOB_ID" ]] || fail "auto-delete regression returned no job id"
curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
    "$BASE/internal/v1/admin/photos/$AUTO_PHOTO_ID" >/dev/null
JOB_STATUS=""
for _ in $(seq 1 150); do
    JOB_STATUS="$(mysql_root oneimg -e \
        "SELECT status FROM jobs WHERE id = '$AUTO_JOB_ID'" | tr -d '\r')"
    [[ "$JOB_STATUS" == "completed" ]] && break
    sleep 0.1
done
[[ "$JOB_STATUS" == "completed" ]] || fail "auto-delete job ended as $JOB_STATUS"
[[ "$(mysql_root oneimg -e \
    "SELECT COUNT(*) FROM photo_trash WHERE id = '$AUTO_PHOTO_ID'")" == 0 ]] ||
    fail "due auto-delete left the photo in trash"
[[ "$(mysql_root oneimg -e \
    "SELECT COUNT(*) FROM worker_object_cleanup WHERE job_id = '$AUTO_JOB_ID'")" == 0 ]] ||
    fail "due auto-delete left object cleanup pending"
RESTORE_STATUS="$(curl -sS -o "$TMP_DIR/restore-expired.json" -w '%{http_code}' \
    -X POST -H "Authorization: Bearer $TOKEN" \
    "$BASE/internal/v1/admin/photo-trash/$AUTO_PHOTO_ID/restore")"
[[ "$RESTORE_STATUS" == 404 ]] ||
    fail "auto-deleted photo was restored with HTTP $RESTORE_STATUS"

{
    printf '%s\n' "INSERT INTO photo_trash
        (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height,
         created_at, deleted_at, deleted_by) VALUES"
    for index in $(seq 1 501); do
        separator=","
        if (( index == 501 )); then separator=""; fi
        printf "('mysql-trash-%03d', '$USER_ID', NULL, 'mysql-trash-%03d.png', '$USER_ID/mysql-trash-%03d.png', NULL, 'image/png', 1, 1, 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 'admin-1')%s\n" \
            "$index" "$index" "$index" "$separator"
    done
} > "$TMP_DIR/trash-page.sql"
mysql_root oneimg < "$TMP_DIR/trash-page.sql"
: > "$TMP_DIR/trash-page-ids"
for page in $(seq 1 26); do
    TRASH_PAGE="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
        "$BASE/internal/v1/admin/photo-trash?page=$page&per_page=20&search=mysql-trash-")"
    jq -e '.meta.total == 501' <<<"$TRASH_PAGE" >/dev/null ||
        fail "recycle-bin total changed on page $page"
    jq -r '.data[].id' <<<"$TRASH_PAGE" >> "$TMP_DIR/trash-page-ids"
done
[[ "$(wc -l < "$TMP_DIR/trash-page-ids")" == 501 ]] ||
    fail "recycle-bin traversal did not return 501 rows"
[[ "$(sort -u "$TMP_DIR/trash-page-ids" | wc -l)" == 501 ]] ||
    fail "recycle-bin traversal duplicated or omitted rows with equal timestamps"
mysql_root oneimg -e "DELETE FROM photo_trash WHERE filename LIKE 'mysql-trash-%'"

mysql_root oneimg -e \
    "UPDATE jobs SET status = 'completed' WHERE id = '$AUTO_JOB_ID'"
mysql_root oneimg -e \
    "INSERT INTO photos
     (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
     VALUES ('legacy-auto-delete', '$USER_ID', NULL, 'legacy.png', '$USER_ID/legacy.png',
             NULL, 'image/png', 1, 1, 1, '2026-01-01T00:00:00Z')"
mysql_root oneimg -e \
    "INSERT INTO jobs
     (id, user_id, kind, status, payload, created_at, updated_at, run_at, generation)
     VALUES ('legacy-auto-job', '$USER_ID', 'auto_delete_photo', 'completed',
             '{\"photo_id\":\"legacy-auto-delete\",\"delete_at\":\"2000-01-01T00:00:00Z\"}',
             '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z',
             '2000-01-01T00:00:00Z', 1)"
LEGACY_STATUS=""
for _ in $(seq 1 150); do
    LEGACY_STATUS="$(mysql_root oneimg -e \
        "SELECT COUNT(*) FROM photos WHERE id = 'legacy-auto-delete'" | tr -d '\r')"
    [[ "$LEGACY_STATUS" == 0 ]] && break
    sleep 0.1
done
[[ "$LEGACY_STATUS" == 0 ]] ||
    fail "completed legacy auto-delete job was not recovered"

"${COMPOSE[@]}" stop scheduler core >/dev/null
mysql_root oneimg -e \
    "INSERT INTO photos
     (id, user_id, album_id, filename, path, thumbnail_path, mime, size, width, height, created_at)
     VALUES ('scheduler-first-photo', '$USER_ID', NULL, 'scheduler-first.png',
             '$USER_ID/scheduler-first.png', NULL, 'image/png', 1, 1, 1,
             '2000-01-01T00:00:00Z')"
mysql_root oneimg -e \
    "INSERT INTO jobs
     (id, user_id, kind, status, payload, created_at, updated_at, run_at, generation)
     VALUES ('scheduler-first-job', '$USER_ID', 'auto_delete_photo', 'completed',
             '{\"photo_id\":\"scheduler-first-photo\",\"delete_at\":\"2000-01-01T00:00:00Z\"}',
             '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z',
             '2000-01-01T00:00:00Z', 1)"
"${COMPOSE[@]}" start scheduler >/dev/null
SCHEDULER_PRESERVED=1
for _ in $(seq 1 100); do
    SCHEDULER_JOB_STATUS="$(mysql_root oneimg -e \
        "SELECT status FROM jobs WHERE id = 'scheduler-first-job'" | tr -d '\r')"
    if [[ "$SCHEDULER_JOB_STATUS" == "queued" ]]; then
        SCHEDULER_PRESERVED=0
        break
    fi
    [[ "$SCHEDULER_JOB_STATUS" == "completed" ]] || break
    sleep 0.1
done
[[ "$SCHEDULER_PRESERVED" == 0 ]] ||
    fail "scheduler pruned an overdue auto-delete before the core recovered it"
"${COMPOSE[@]}" start core >/dev/null
ready=0
for _ in $(seq 1 150); do
    if curl -fsS --max-time 2 "$BASE/ready" 2>/dev/null |
        jq -e '.ready == true' >/dev/null 2>&1; then
        ready=1
        break
    fi
    sleep 0.2
done
[[ "$ready" == 1 ]] || fail "core did not restart after scheduler-first recovery test"
SCHEDULER_FIRST_PHOTO=1
for _ in $(seq 1 150); do
    if [[ "$(mysql_root oneimg -e \
        "SELECT COUNT(*) FROM photos WHERE id = 'scheduler-first-photo'" | tr -d '\r')" == 0 ]]; then
        SCHEDULER_FIRST_PHOTO=0
        break
    fi
    sleep 0.1
done
[[ "$SCHEDULER_FIRST_PHOTO" == 0 ]] ||
    fail "scheduler-first overdue auto-delete was not executed after the core started"

KEEP_UPLOAD="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/tiny.png;type=image/png;filename=keep-old.png" \
    "$BASE/api/v2/user/photos/upload")"
KEEP_PHOTO_ID="$(jq -r '.id // empty' <<<"$KEEP_UPLOAD")"
KEEP_PATH="$(jq -r '.path // empty' <<<"$KEEP_UPLOAD")"
[[ -n "$KEEP_PHOTO_ID" && -n "$KEEP_PATH" ]] ||
    fail "orphan-cleanup control upload failed"
KEEP_THUMBNAIL="$(mysql_root oneimg -e \
    "SELECT thumbnail_path FROM photos WHERE id = '$KEEP_PHOTO_ID'" | tr -d '\r')"
printf 'old orphan bytes' > "$TMP_DIR/mysql-old-orphan.bin"
"${COMPOSE[@]}" cp "$TMP_DIR/mysql-old-orphan.bin" \
    core:/data/uploads/mysql-old-orphan.bin >/dev/null
"${COMPOSE[@]}" exec -T core touch -d '48 hours ago' \
    "/data/uploads/$KEEP_PATH" "/data/uploads/$KEEP_THUMBNAIL" \
    /data/uploads/mysql-old-orphan.bin
"${COMPOSE[@]}" restart core >/dev/null
ready=0
for _ in $(seq 1 150); do
    if curl -fsS --max-time 2 "$BASE/ready" 2>/dev/null |
        jq -e '.ready == true' >/dev/null 2>&1; then
        ready=1
        break
    fi
    sleep 0.2
done
[[ "$ready" == 1 ]] || fail "core did not recover after orphan-cleanup restart"
ORPHAN_PRESENT=1
for _ in $(seq 1 150); do
    if "${COMPOSE[@]}" exec -T core test ! -e /data/uploads/mysql-old-orphan.bin; then
        ORPHAN_PRESENT=0
        break
    fi
    sleep 0.1
done
[[ "$ORPHAN_PRESENT" == 0 ]] ||
    fail "MySQL orphan cleanup could not decode the referenced-path result"
"${COMPOSE[@]}" exec -T core test -f "/data/uploads/$KEEP_PATH"
"${COMPOSE[@]}" exec -T core test -f "/data/uploads/$KEEP_THUMBNAIL"
curl -fsS "$BASE/api/v2/photos/$KEEP_PHOTO_ID/file" -o "$TMP_DIR/keep-original.png"
cmp "$TMP_DIR/tiny.png" "$TMP_DIR/keep-original.png" ||
    fail "orphan cleanup changed a referenced original"
[[ "$(curl -sS -o /dev/null -w '%{http_code}' \
    "$BASE/api/v2/photos/$KEEP_PHOTO_ID/thumbnail")" == 200 ]] ||
    fail "orphan cleanup removed a referenced thumbnail"

CONCURRENT_RESTORE_500=0
for round in 1 2 3; do
    ROUND_IDS=()
    ROUND_JOBS=()
    for index in $(seq 1 32); do
        CONCURRENT_UPLOAD="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
            -F "file=@$TMP_DIR/tiny.png;type=image/png;filename=contention-$round-$index.png" \
            "$BASE/api/v2/user/photos/upload")"
        CONCURRENT_ID="$(jq -r '.id // empty' <<<"$CONCURRENT_UPLOAD")"
        [[ -n "$CONCURRENT_ID" ]] || fail "contention upload returned no id"
        CONCURRENT_SCHEDULE="$(curl -fsS -X POST -H "Authorization: Bearer $TOKEN" \
            -H 'Content-Type: application/json' -d '{"after_seconds":1}' \
            "$BASE/api/v2/user/photos/$CONCURRENT_ID/auto-delete")"
        CONCURRENT_JOB="$(jq -r '.job_id // empty' <<<"$CONCURRENT_SCHEDULE")"
        [[ -n "$CONCURRENT_JOB" ]] || fail "contention auto-delete returned no job id"
        ROUND_IDS+=("$CONCURRENT_ID")
        ROUND_JOBS+=("$CONCURRENT_JOB")
    done
    sleep 0.8
    for id in "${ROUND_IDS[@]}"; do
        curl -sS -o /dev/null -w '%{http_code}' -X DELETE \
            -H "Authorization: Bearer $TOKEN" \
            "$BASE/internal/v1/admin/photos/$id" \
            > "$TMP_DIR/move-$round-$id.code" &
    done
    wait
    for id in "${ROUND_IDS[@]}"; do
        code="$(cat "$TMP_DIR/move-$round-$id.code")"
        [[ "$code" != 500 ]] ||
            fail "concurrent trash move returned HTTP 500 in round $round"
        case "$code" in
            200|400|404) ;;
            *) fail "concurrent trash move returned unexpected HTTP $code in round $round" ;;
        esac
    done
    for id in "${ROUND_IDS[@]}"; do
        curl -sS -o /dev/null -w '%{http_code}' -X POST \
            -H "Authorization: Bearer $TOKEN" \
            "$BASE/internal/v1/admin/photo-trash/$id/restore" \
            > "$TMP_DIR/restore-$round-$id.code" &
    done
    wait
    for id in "${ROUND_IDS[@]}"; do
        code="$(cat "$TMP_DIR/restore-$round-$id.code")"
        if [[ "$code" == 500 ]]; then
            CONCURRENT_RESTORE_500=$((CONCURRENT_RESTORE_500 + 1))
        fi
    done
    ID_LIST="$(printf "'%s'," "${ROUND_IDS[@]}")"
    ID_LIST="${ID_LIST%,}"
    JOB_LIST="$(printf "'%s'," "${ROUND_JOBS[@]}")"
    JOB_LIST="${JOB_LIST%,}"
    PENDING=1
    for _ in $(seq 1 200); do
        PENDING="$(mysql_root oneimg -e \
            "SELECT COUNT(*) FROM jobs
             WHERE id IN ($JOB_LIST) AND status <> 'completed'" | tr -d '\r')"
        [[ "$PENDING" == 0 ]] && break
        sleep 0.1
    done
    [[ "$PENDING" == 0 ]] ||
        fail "contention auto-delete jobs did not complete in round $round"
    [[ "$(mysql_root oneimg -e \
        "SELECT COUNT(*) FROM photos WHERE id IN ($ID_LIST)")" == 0 ]] ||
        fail "contention round $round left photos behind"
    [[ "$(mysql_root oneimg -e \
        "SELECT COUNT(*) FROM photo_trash WHERE id IN ($ID_LIST)")" == 0 ]] ||
        fail "contention round $round left trashed photos behind"
    [[ "$(mysql_root oneimg -e \
        "SELECT COUNT(*) FROM worker_object_cleanup WHERE job_id IN ($JOB_LIST)")" == 0 ]] ||
        fail "contention round $round left object cleanup pending"
    if [[ "$CONCURRENT_RESTORE_500" != 0 ]]; then
        fail "concurrent trash restore returned HTTP 500"
    fi
done
RETRY_COUNT="$("${COMPOSE[@]}" logs --no-color core 2>/dev/null |
    grep -c 'transient database lock; retrying' || true)"
printf 'MySQL contention rounds passed without HTTP 500 (retries observed: %s)\n' \
    "${RETRY_COUNT:-0}"

mkdir -p "$TMP_DIR/config" "$TMP_DIR/backups"
copy_uploads "$TMP_DIR/live-uploads"
printf 'ONEIMG_BRAND=OneimgPro\n' > "$TMP_DIR/config/oneimg.env"
LIVE_URL="mysql://oneimg:$ONEIMG_MYSQL_PASSWORD@127.0.0.1:$ONEIMG_MYSQL_PORT/oneimg"
BACKUP_DIR="$(ONEIMG_DATABASE_URL="$LIVE_URL" \
    ONEIMG_UPLOAD_DIR="$TMP_DIR/live-uploads" \
    ONEIMG_CONFIG_DIR="$TMP_DIR/config" \
    ONEIMG_BACKUP_DIR="$TMP_DIR/backups" \
    scripts/operations.sh backup 2>"$TMP_DIR/backup.log")"
[[ -f "$BACKUP_DIR/SHA256SUMS" ]] || fail "MySQL backup was not created"

mysql_root -e "DROP DATABASE IF EXISTS $SCRATCH_NAME; CREATE DATABASE $SCRATCH_NAME"
SCRATCH_URL="mysql://root:$ONEIMG_MYSQL_ROOT_PASSWORD@127.0.0.1:$ONEIMG_MYSQL_PORT/$SCRATCH_NAME"
ONEIMG_DATABASE_URL="$LIVE_URL" \
ONEIMG_SCRATCH_DATABASE_URL="$SCRATCH_URL" \
ONEIMG_UPLOAD_DIR="$TMP_DIR/live-uploads" \
ONEIMG_CONFIG_DIR="$TMP_DIR/config" \
ONEIMG_KEEP_SCRATCH=1 TMPDIR="$TMP_DIR" \
    scripts/operations.sh restore "$BACKUP_DIR" >"$TMP_DIR/restore.out" \
    2>"$TMP_DIR/restore.log"
grep -q '^SCRATCH_DIR=' "$TMP_DIR/restore.out" || fail "scratch restore did not complete"

for table in users albums photos; do
    live_count="$(mysql_root oneimg -e "SELECT COUNT(*) FROM $table")"
    scratch_count="$(mysql_root "$SCRATCH_NAME" -e "SELECT COUNT(*) FROM $table")"
    [[ "$live_count" == "$scratch_count" && "$live_count" -gt 0 ]] ||
        fail "$table restore count mismatch: live=$live_count scratch=$scratch_count"
done
mysql_root -e "DROP DATABASE IF EXISTS $SCRATCH_NAME"

cat > "$TMP_DIR/check-container.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
[[ "$(docker inspect --format '{{.State.Running}}' "$1")" == true ]]
EOF
chmod 755 "$TMP_DIR/check-container.sh"
CORE_ID="$("${COMPOSE[@]}" ps -q core)"
SCHEDULER_ID="$("${COMPOSE[@]}" ps -q scheduler)"
ONEIMG_BASE_URL="$BASE" \
ONEIMG_EXPECTED_VERSION="$EXPECTED_VERSION" \
ONEIMG_DATABASE_URL="$LIVE_URL" \
ONEIMG_SCHEDULER_CHECK="$TMP_DIR/check-container.sh $SCHEDULER_ID" \
ONEIMG_WORKER_CHECK="$TMP_DIR/check-container.sh $CORE_ID" \
    scripts/operations.sh monitor "$BACKUP_DIR"

printf 'MySQL Compose, upload, album, backup, restore, and monitor checks passed\n'
