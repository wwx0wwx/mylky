#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
EMAIL="csrf-$(date +%s)@example.com"
JAR="$(mktemp)"
trap 'rm -f "$JAR"' EXIT

curl -fsS -c "$JAR" -X POST "$BASE/api/v2/auth/register" \
    -H 'content-type: application/json' \
    --data "{\"email\":\"$EMAIL\",\"password\":\"password123\"}" >/dev/null

without=$(curl -sS -b "$JAR" -o /dev/null -w '%{http_code}' \
    -X POST "$BASE/api/v2/user/albums" \
    -H 'content-type: application/json' --data '{"name":"csrf"}')
csrf=$(awk '$6 == "oneimg_csrf" {print $7}' "$JAR")
with=$(curl -sS -b "$JAR" -H "x-csrf-token: $csrf" -o /dev/null -w '%{http_code}' \
    -X POST "$BASE/api/v2/user/albums" \
    -H 'content-type: application/json' --data '{"name":"csrf-ok"}')

test "$without" = 403
test "$with" = 200
echo "CSRF security checks passed"
