#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
OUTPUT="${ONEIMG_PUBLIC_OUTPUT:-apps/public/.output/server/index.mjs}"
PORT="${ONEIMG_SSR_TEST_PORT:-3001}"
STAMP="$(date +%s%N)"
EMAIL="ssr-base-$STAMP@example.com"
ADMIN_EMAIL="browser-admin@oneimg.test"
ADMIN_PASSWORD="TestPass!2026"
FILENAME="ssr-base-$STAMP.png"
TMP_DIR="$(mktemp -d)"
PUBLIC_PID=""

cleanup() {
    set +e
    [[ -n "$PUBLIC_PID" ]] && kill "$PUBLIC_PID" >/dev/null 2>&1
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC' |
    base64 -d >"$TMP_DIR/tiny.png"
if [[ "$(curl -fsS "$BASE/api/v2/install/status" | jq -r '.installed')" != true ]]; then
    curl -fsS -H 'Content-Type: application/json' \
        -d "{\"name\":\"Browser Admin\",\"email\":\"$ADMIN_EMAIL\",\"password\":\"$ADMIN_PASSWORD\"}" \
        "$BASE/api/v2/install" >/dev/null
fi
REGISTER="$(curl -fsS -H 'Content-Type: application/json' \
    -d "{\"name\":\"SSR Base\",\"email\":\"$EMAIL\",\"password\":\"password123\"}" \
    "$BASE/api/v2/auth/register")"
TOKEN="$(jq -r '.token // empty' <<<"$REGISTER")"
[[ -n "$TOKEN" ]] || { echo "FAIL: registration did not return a token" >&2; exit 1; }
curl -fsS -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/tiny.png;type=image/png;filename=$FILENAME" \
    "$BASE/api/v2/user/photos/upload" >/dev/null

PORT="$PORT" HOST=127.0.0.1 \
NUXT_SERVER_API_BASE="$BASE" \
NUXT_PUBLIC_API_BASE="http://127.0.0.1:9" \
node "$OUTPUT" >"$TMP_DIR/public.log" 2>&1 &
PUBLIC_PID=$!

for _ in $(seq 1 60); do
    if curl -fsS "http://127.0.0.1:$PORT/explore" >"$TMP_DIR/explore.html" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
grep -q "$FILENAME" "$TMP_DIR/explore.html" ||
    { echo "FAIL: SSR did not use NUXT_SERVER_API_BASE" >&2; cat "$TMP_DIR/public.log" >&2; exit 1; }

echo "Public SSR API-base checks passed"
