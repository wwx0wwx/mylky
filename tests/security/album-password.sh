#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
STAMP="$(date +%s%N)"
EMAIL="album-password-$STAMP@example.com"
PASSWORD='album-secret'
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

expect_status() {
    local expected="$1"
    shift
    local actual
    actual="$(curl -sS -o "$TMP_DIR/body" -w '%{http_code}' "$@")"
    if [[ "$actual" != "$expected" ]]; then
        cat "$TMP_DIR/body" >&2
        fail "expected HTTP $expected, got $actual for $*"
    fi
}

printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC' |
    base64 -d >"$TMP_DIR/tiny.png"

REGISTER="$(curl -fsS -H 'Content-Type: application/json' \
    -d "{\"name\":\"Album Flow\",\"email\":\"$EMAIL\",\"password\":\"password123\"}" \
    "$BASE/api/v2/auth/register")"
TOKEN="$(jq -r '.token // empty' <<<"$REGISTER")"
USER_ID="$(jq -r '.user.id // empty' <<<"$REGISTER")"
[[ -n "$TOKEN" && -n "$USER_ID" ]] || fail "registration did not return token and user id"

PHOTO="$(curl -fsS -H "Authorization: Bearer $TOKEN" \
    -F "file=@$TMP_DIR/tiny.png;type=image/png;filename=protected-$STAMP.png" \
    "$BASE/api/v2/user/photos/upload")"
PHOTO_ID="$(jq -r '.id // empty' <<<"$PHOTO")"
PHOTO_PATH="$(jq -r '.path // empty' <<<"$PHOTO")"
[[ -n "$PHOTO_ID" && -n "$PHOTO_PATH" ]] || fail "upload did not return photo id and path"

ALBUM="$(curl -fsS -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d "{\"name\":\"Protected $STAMP\"}" "$BASE/api/v2/user/albums")"
ALBUM_ID="$(jq -r '.id // empty' <<<"$ALBUM")"
[[ -n "$ALBUM_ID" ]] || fail "album creation did not return id"

curl -fsS -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d "{\"photo_ids\":[\"$PHOTO_ID\"]}" \
    "$BASE/api/v2/user/albums/$ALBUM_ID/photos" >/dev/null
curl -fsS -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d "{\"password\":\"$PASSWORD\"}" \
    "$BASE/api/v2/user/albums/$ALBUM_ID/password" >/dev/null

expect_status 400 "$BASE/api/v2/albums/$ALBUM_ID/photos"
expect_status 400 "$BASE/api/v2/albums/$ALBUM_ID/photos?password=wrong"
expect_status 200 "$BASE/api/v2/albums/$ALBUM_ID/photos?password=$PASSWORD"
jq -e --arg id "$PHOTO_ID" '.data | map(.id) | index($id) != null' "$TMP_DIR/body" >/dev/null ||
    fail "correct album password did not return the photo"

curl -fsS "$BASE/api/v2/explore/photos?search=protected-$STAMP" >"$TMP_DIR/explore.json"
jq -e --arg id "$PHOTO_ID" '[.data[].id] | index($id) == null' "$TMP_DIR/explore.json" >/dev/null ||
    fail "protected album photo leaked into explore"

curl -fsS "$BASE/api/v2/users/$USER_ID/photos" >"$TMP_DIR/user-photos.json"
jq -e --arg id "$PHOTO_ID" '[.data[].id] | index($id) == null' "$TMP_DIR/user-photos.json" >/dev/null ||
    fail "protected album photo leaked into public user photos"

for path in \
    "/api/v2/photos/$PHOTO_ID" \
    "/api/v2/photos/$PHOTO_ID/file" \
    "/api/v2/photos/$PHOTO_ID/thumbnail" \
    "/api/v2/photos/$PHOTO_ID/likes" \
    "/api/v2/photos/$PHOTO_ID/tags" \
    "/uploads/$PHOTO_PATH"; do
    expect_status 400 "$BASE$path"
    grep -q '"message":"album password is required"' "$TMP_DIR/body" ||
        fail "missing password did not return the expected error for $path"
    expect_status 400 "$BASE$path?password=wrong"
    grep -q '"message":"album password is incorrect"' "$TMP_DIR/body" ||
        fail "wrong password did not return the expected error for $path"
    expect_status 200 "$BASE$path?password=$PASSWORD"
done

curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
    "$BASE/api/v2/user/albums/$ALBUM_ID/password" >/dev/null
curl -fsS "$BASE/api/v2/explore/photos?search=protected-$STAMP" >"$TMP_DIR/explore-after-clear.json"
jq -e --arg id "$PHOTO_ID" '.data | map(.id) | index($id) != null' \
    "$TMP_DIR/explore-after-clear.json" >/dev/null ||
    fail "photo did not return to explore after clearing the album password"

echo "Album password authorization checks passed"
