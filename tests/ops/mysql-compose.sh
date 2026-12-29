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
    for index in $(seq 1 51); do
        separator=","
        if (( index == 51 )); then separator=""; fi
        printf "('mysql-trash-%02d', 'user-1', NULL, 'mysql-trash-%02d.png', 'user-1/mysql-trash-%02d.png', NULL, 'image/png', 1, 1, 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:%02dZ', 'admin-1')%s\n" \
            "$index" "$index" "$index" "$index" "$separator"
    done
} > "$TMP_DIR/trash-page.sql"
mysql_root oneimg < "$TMP_DIR/trash-page.sql"
TRASH_PAGE_1="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    "$BASE/internal/v1/admin/photo-trash?page=1&per_page=50&search=mysql-trash-")"
jq -e '.meta.total == 51 and (.data | length) == 50' <<<"$TRASH_PAGE_1" >/dev/null ||
    fail "first recycle-bin page did not contain 50 of 51 rows"
TRASH_PAGE_2="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    "$BASE/internal/v1/admin/photo-trash?page=2&per_page=50&search=mysql-trash-")"
jq -e '.meta.total == 51 and (.data | length) == 1' <<<"$TRASH_PAGE_2" >/dev/null ||
    fail "second recycle-bin page did not contain the fifty-first row"
mysql_root oneimg -e "DELETE FROM photo_trash WHERE filename LIKE 'mysql-trash-%'"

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
