#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

PORT="${ONEIMG_STABILITY_PORT:-18190}"
BASE="http://127.0.0.1:$PORT"
TMP_DIR="$(mktemp -d)"
CORE_PID=""

cleanup() {
    local status=$?
    trap - EXIT
    set +e
    if [[ -n "$CORE_PID" ]]; then
        kill "$CORE_PID" 2>/dev/null
        wait "$CORE_PID" 2>/dev/null
    fi
    rm -rf -- "$TMP_DIR"
    exit "$status"
}
trap cleanup EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

start_core() {
    ONEIMG_DATABASE_URL="sqlite://$TMP_DIR/oneimg.db" \
    ONEIMG_UPLOAD_DIR="$TMP_DIR/uploads" \
    ONEIMG_BIND_ADDR="127.0.0.1:$PORT" \
    ONEIMG_PUBLIC_BASE_URL="$BASE" \
    ONEIMG_CORS_ORIGINS="http://127.0.0.1:3000" \
    ONEIMG_LICENSE_MODE=local \
        "$ROOT/target/debug/oneimg-core" >"$TMP_DIR/core.log" 2>&1 &
    CORE_PID=$!
    for _ in $(seq 1 150); do
        if curl -fsS --max-time 1 "$BASE/ready" >/dev/null 2>&1; then
            return
        fi
        sleep 0.1
    done
    cat "$TMP_DIR/core.log" >&2
    fail "core did not become ready"
}

stop_core() {
    [[ -n "$CORE_PID" ]] || return
    kill "$CORE_PID"
    wait "$CORE_PID" 2>/dev/null || true
    CORE_PID=""
}

upload_photo() {
    local filename="$1"
    curl -fsS -H "Authorization: Bearer $TOKEN" \
        -F "file=@$TMP_DIR/tiny.png;type=image/png;filename=$filename" \
        "$BASE/api/v2/user/photos/upload"
}

photo_status() {
    curl -sS -o "$TMP_DIR/photo-response" -w '%{http_code}' \
        -H "Authorization: Bearer $TOKEN" "$BASE/api/v2/user/photos/$1"
}

dump_job_diagnostics() {
    python3 - "$TMP_DIR/oneimg.db" "$1" "$2" <<'PY'
import sqlite3
import sys
connection = sqlite3.connect(sys.argv[1])
row = connection.execute(
    """SELECT kind, status, run_at, lease_owner, lease_expires_at, generation,
              payload, updated_at
       FROM jobs WHERE id = ?""",
    (sys.argv[2],),
).fetchone()
photo = connection.execute(
    "SELECT COUNT(*) FROM photos WHERE id = ?", (sys.argv[3],)
).fetchone()
print(f"job={row!r}", file=sys.stderr)
print(f"photo_row_count={photo[0]}", file=sys.stderr)
connection.close()
PY
    tail -n 50 "$TMP_DIR/core.log" >&2 || true
}

for command in curl jq python3; do
    command -v "$command" >/dev/null 2>&1 || fail "required command not found: $command"
done
[[ -x "$ROOT/target/debug/oneimg-core" ]] || fail "build oneimg-core first"
printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC' |
    base64 -d >"$TMP_DIR/tiny.png"
start_core

REGISTER="$(curl -fsS -H 'Content-Type: application/json' \
    -d '{"name":"Stability Flow","email":"stability@example.com","password":"password123"}' \
    "$BASE/api/v2/auth/register")"
TOKEN="$(jq -r '.token // empty' <<<"$REGISTER")"
[[ -n "$TOKEN" ]] || fail "registration did not return a token"

FIRST="$(upload_photo first.png)"
SECOND="$(upload_photo second.png)"
FIRST_ID="$(jq -r '.id' <<<"$FIRST")"
SECOND_ID="$(jq -r '.id' <<<"$SECOND")"
[[ -n "$FIRST_ID" && -n "$SECOND_ID" ]] || fail "uploads did not return ids"

curl -fsS -X PUT -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' \
    -d '{"site_name":"Persisted OneimgPro"}' \
    "$BASE/internal/v1/admin/settings" >/dev/null
[[ "$(curl -fsS "$BASE/api/v2/settings/public" | jq -r '.site_name')" == "Persisted OneimgPro" ]] ||
    fail "site setting was not applied"

curl -fsS -X POST -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' -d '{"after_seconds":7}' \
    "$BASE/api/v2/user/photos/$SECOND_ID/auto-delete" >/dev/null
START_MS="$(date +%s%3N)"
EXPORT="$(curl -fsS -X POST -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' -d '{"format":"zip"}' \
    "$BASE/api/v2/user/exports")"
EXPORT_ID="$(jq -r '.id // empty' <<<"$EXPORT")"
[[ -n "$EXPORT_ID" ]] || fail "export did not return an id"
EXPORT_STATUS=""
for _ in $(seq 1 200); do
    EXPORT_STATUS="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
        "$BASE/api/v2/user/exports/$EXPORT_ID" | jq -r '.status // empty')"
    [[ "$EXPORT_STATUS" == "completed" ]] && break
    [[ "$EXPORT_STATUS" == "failed" ]] && fail "export failed while a future delete was pending"
    sleep 0.1
done
ELAPSED_MS=$(( $(date +%s%3N) - START_MS ))
[[ "$EXPORT_STATUS" == "completed" ]] || fail "export did not complete"
(( ELAPSED_MS < 7000 )) || fail "future delete blocked export for ${ELAPSED_MS}ms"
[[ "$(photo_status "$SECOND_ID")" == 200 ]] || fail "future delete ran before its due time"
curl -fsS -H "Authorization: Bearer $TOKEN" \
    "$BASE/api/v2/user/exports/$EXPORT_ID/download" -o "$TMP_DIR/export.zip"
python3 - "$TMP_DIR/export.zip" <<'PY'
import sys
import zipfile
with zipfile.ZipFile(sys.argv[1]) as archive:
    assert archive.testzip() is None
    assert len(archive.namelist()) >= 2
PY

for _ in $(seq 1 200); do
    [[ "$(photo_status "$SECOND_ID")" == 404 ]] && break
    sleep 0.1
done
[[ "$(photo_status "$SECOND_ID")" == 404 ]] || fail "scheduled delete did not run"

THIRD="$(upload_photo third.png)"
THIRD_ID="$(jq -r '.id' <<<"$THIRD")"
SCHEDULED="$(curl -fsS -X POST -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' -d '{"after_seconds":60}' \
    "$BASE/api/v2/user/photos/$THIRD_ID/auto-delete")"
JOB_ID="$(jq -r '.job_id // empty' <<<"$SCHEDULED")"
[[ -n "$JOB_ID" ]] || fail "scheduled delete did not return a job id"
stop_core
python3 - "$TMP_DIR/oneimg.db" "$JOB_ID" <<'PY'
import json
import sqlite3
import sys
connection = sqlite3.connect(sys.argv[1])
row = connection.execute(
    "SELECT payload FROM jobs WHERE id = ?", (sys.argv[2],)
).fetchone()
assert row is not None
payload = json.loads(row[0])
payload["delete_at"] = "2000-01-01T00:00:00Z"
connection.execute("""UPDATE jobs SET status = 'running', lease_owner = 'crashed-worker',
                    lease_expires_at = '2000-01-01T00:00:00Z',
                    run_at = '2000-01-01T00:00:00Z', payload = ? WHERE id = ?""",
                   (json.dumps(payload, separators=(",", ":")), sys.argv[2]))
assert connection.total_changes == 1
connection.commit()
connection.close()
PY
start_core
for _ in $(seq 1 250); do
    [[ "$(photo_status "$THIRD_ID")" == 404 ]] && break
    sleep 0.1
done
if [[ "$(photo_status "$THIRD_ID")" != 404 ]]; then
    dump_job_diagnostics "$JOB_ID" "$THIRD_ID"
    fail "expired lease was not recovered after restart"
fi
[[ "$(curl -fsS "$BASE/api/v2/settings/public" | jq -r '.site_name')" == "Persisted OneimgPro" ]] ||
    fail "site setting was lost after restart"
EXPECTED_VERSION="$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
curl -fsS "$BASE/health" | jq -e --arg version "$EXPECTED_VERSION" \
    '.status == "ok" and .version == $version' >/dev/null || fail "health version mismatch"

printf 'Stability flow passed (export %sms, restart recovery and settings persistence verified)\n' "$ELAPSED_MS"
