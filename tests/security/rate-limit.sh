#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
LIMIT="${ONEIMG_RATE_LIMIT_LIMIT:-${ONEIMG_RATE_LIMIT_PER_MINUTE:-600}}"
TMP_DIR="$(mktemp -d)"
IP="203.0.113.$((RANDOM % 200 + 1))"
trap 'rm -rf "$TMP_DIR"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

[[ "$LIMIT" -gt 0 ]] || fail "rate limit test requires a positive limit"

for _ in $(seq 1 "$LIMIT"); do
    status="$(curl -sS -o /dev/null -w '%{http_code}' \
        -H "X-Forwarded-For: $IP" "$BASE/api/v2/settings/public")"
    [[ "$status" == "200" ]] || fail "request within limit returned HTTP $status"
done

status="$(curl -sS -D "$TMP_DIR/headers" -o "$TMP_DIR/body" -w '%{http_code}' \
    -H "X-Forwarded-For: $IP" "$BASE/api/v2/settings/public")"
[[ "$status" == "429" ]] || fail "request over limit returned HTTP $status"
grep -q '"message":"rate limit exceeded"' "$TMP_DIR/body" ||
    fail "429 response did not contain the rate-limit message"
grep -qi "^x-ratelimit-limit: $LIMIT" "$TMP_DIR/headers" ||
    fail "429 response did not expose x-ratelimit-limit"
grep -qi '^retry-after:' "$TMP_DIR/headers" ||
    fail "429 response did not expose retry-after"

status="$(curl -sS -o /dev/null -w '%{http_code}' \
    -H "X-Forwarded-For: 198.51.100.$((RANDOM % 200 + 1))" \
    "$BASE/api/v2/settings/public")"
[[ "$status" == "200" ]] || fail "a different client was unexpectedly limited"

echo "Rate-limit checks passed"
