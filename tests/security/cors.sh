#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
ORIGIN="${ONEIMG_CORS_ORIGIN:-http://127.0.0.1:3000}"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

header_value() {
    tr -d '\r' <"$1" | awk -F': ' -v key="$2" '
        tolower($1) == tolower(key) { print $2; exit }
    '
}

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

status="$(curl -sS -D "$TMP_DIR/preflight.headers" -o "$TMP_DIR/preflight.body" \
    -w '%{http_code}' -X OPTIONS "$BASE/api/v2/auth/register" \
    -H "Origin: $ORIGIN" \
    -H 'Access-Control-Request-Method: POST' \
    -H 'Access-Control-Request-Headers: content-type,x-csrf-token,x-album-grant')"
[[ "$status" == "200" || "$status" == "204" ]] ||
    fail "credentialed preflight returned HTTP $status"

allowed_origin="$(header_value "$TMP_DIR/preflight.headers" access-control-allow-origin)"
allowed_credentials="$(header_value "$TMP_DIR/preflight.headers" access-control-allow-credentials)"
allowed_headers="$(header_value "$TMP_DIR/preflight.headers" access-control-allow-headers | tr '[:upper:]' '[:lower:]')"

[[ "$allowed_origin" == "$ORIGIN" ]] ||
    fail "preflight allowed origin '$allowed_origin', expected '$ORIGIN'"
[[ "$allowed_credentials" == "true" ]] ||
    fail "preflight did not allow credentials"
[[ "$allowed_headers" == *"content-type"* && "$allowed_headers" == *"x-csrf-token"* && "$allowed_headers" == *"x-album-grant"* ]] ||
    fail "preflight did not echo requested headers: '$allowed_headers'"

curl -sS -D "$TMP_DIR/actual.headers" -o /dev/null \
    "$BASE/api/v2/settings/public" -H "Origin: $ORIGIN"
allowed_origin="$(header_value "$TMP_DIR/actual.headers" access-control-allow-origin)"
allowed_credentials="$(header_value "$TMP_DIR/actual.headers" access-control-allow-credentials)"
[[ "$allowed_origin" == "$ORIGIN" ]] ||
    fail "actual response allowed origin '$allowed_origin', expected '$ORIGIN'"
[[ "$allowed_credentials" == "true" ]] ||
    fail "actual response did not allow credentials"

curl -sS -D "$TMP_DIR/disallowed.headers" -o /dev/null \
    "$BASE/api/v2/settings/public" -H 'Origin: https://not-allowed.example'
[[ -z "$(header_value "$TMP_DIR/disallowed.headers" access-control-allow-origin)" ]] ||
    fail "disallowed origin unexpectedly received CORS access"

echo "CORS security checks passed"
