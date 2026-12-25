#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
STAMP="$(date +%s%N)"
EMAIL="upload-size-$STAMP@example.com"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

REGISTER="$(curl -fsS -H 'Content-Type: application/json' \
    -d "{\"name\":\"Upload Size\",\"email\":\"$EMAIL\",\"password\":\"password123\"}" \
    "$BASE/api/v2/auth/register")"
TOKEN="$(jq -r '.token // empty' <<<"$REGISTER")"
[[ -n "$TOKEN" ]] || { echo "FAIL: registration did not return a token" >&2; exit 1; }

dd if=/dev/zero of="$TMP_DIR/2mb.bin" bs=1M count=2 status=none
UPLOAD="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/2mb.bin;type=image/png;filename=upload-size-2mb.png" \
    "$BASE/api/v2/user/photos/upload")"

PHOTO_ID="$(jq -r '.id // empty' <<<"$UPLOAD")"
SIZE="$(jq -r '.size // 0' <<<"$UPLOAD")"
[[ -n "$PHOTO_ID" ]] || { echo "FAIL: upload did not return a photo id" >&2; exit 1; }
[[ "$SIZE" == "2097152" ]] ||
    { echo "FAIL: expected 2097152 bytes, got $SIZE" >&2; exit 1; }

curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
    "$BASE/api/v2/user/photos/$PHOTO_ID" >/dev/null

echo "Upload size checks passed"
