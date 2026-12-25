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

python3 - "$TMP_DIR/2mb.png" <<'PY'
import os
import struct
import sys
import zlib

width = height = 1024
rows = b"".join(b"\x00" + os.urandom(width * 3) for _ in range(height))


def chunk(kind, data):
    return (
        struct.pack(">I", len(data))
        + kind
        + data
        + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
    )


png = (
    b"\x89PNG\r\n\x1a\n"
    + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(rows))
    + chunk(b"IEND", b"")
)
with open(sys.argv[1], "wb") as output:
    output.write(png)
PY
EXPECTED_SIZE="$(stat -c '%s' "$TMP_DIR/2mb.png")"
[[ "$EXPECTED_SIZE" -ge 2097152 ]] ||
    { echo "FAIL: generated PNG is smaller than 2 MB" >&2; exit 1; }
UPLOAD="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/2mb.png;type=image/png;filename=upload-size-2mb.png" \
    "$BASE/api/v2/user/photos/upload")"

PHOTO_ID="$(jq -r '.id // empty' <<<"$UPLOAD")"
SIZE="$(jq -r '.size // 0' <<<"$UPLOAD")"
[[ -n "$PHOTO_ID" ]] || { echo "FAIL: upload did not return a photo id" >&2; exit 1; }
[[ "$SIZE" == "$EXPECTED_SIZE" ]] ||
    { echo "FAIL: expected $EXPECTED_SIZE bytes, got $SIZE" >&2; exit 1; }

curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
    "$BASE/api/v2/user/photos/$PHOTO_ID" >/dev/null

printf 'not an image' >"$TMP_DIR/not-image.txt"
INVALID_STATUS="$(curl -sS -o "$TMP_DIR/invalid.json" -w '%{http_code}' \
    -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/not-image.txt;type=text/plain;filename=not-image.txt" \
    "$BASE/api/v2/user/photos/upload")"
[[ "$INVALID_STATUS" == "400" ]] ||
    { echo "FAIL: invalid image expected 400, got $INVALID_STATUS" >&2; exit 1; }
grep -q 'file is not a supported image' "$TMP_DIR/invalid.json" ||
    { echo "FAIL: invalid image did not return the expected error" >&2; exit 1; }

echo "Upload size checks passed"
