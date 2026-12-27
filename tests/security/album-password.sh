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
for path in \
    "/api/v2/albums/$ALBUM_ID/unlock" \
    "/api/v2/explore/albums/$ALBUM_ID/unlock" \
    "/api/v2/photos/$PHOTO_ID/unlock" \
    "/api/v2/explore/photos/$PHOTO_ID/unlock"; do
    expect_status 400 -X POST -H 'Content-Type: application/json' \
        -d '{"password":"wrong-password"}' "$BASE$path"
    grep -q '"message":"album password is incorrect"' "$TMP_DIR/body" ||
        fail "wrong unlock password was accepted for $path"
done
ALBUM_UNLOCK="$(curl -fsS -X POST -H 'Content-Type: application/json' -d "{\"password\":\"$PASSWORD\"}" "$BASE/api/v2/explore/albums/$ALBUM_ID/unlock")"
ALBUM_GRANT="$(jq -r '.grant.token // empty' <<<"$ALBUM_UNLOCK")"
[[ "$ALBUM_GRANT" =~ ^[0-9a-f]{64}$ ]] || fail "album unlock did not return a 256-bit grant"
[[ "$(jq -r '.unlocked // empty' <<<"$ALBUM_UNLOCK")" == true ]] ||
    fail "album unlock did not confirm the unlocked state"
[[ -n "$(jq -r '.grant.expires_at // empty' <<<"$ALBUM_UNLOCK")" ]] ||
    fail "album unlock did not return an expiry"
[[ "$(jq -r '.album_id // empty' <<<"$ALBUM_UNLOCK")" == "$ALBUM_ID" ]] ||
    fail "album unlock returned the wrong album id"
expect_status 200 -H "X-Album-Grant: $ALBUM_GRANT" "$BASE/api/v2/albums/$ALBUM_ID/photos"
jq -e --arg id "$PHOTO_ID" '.data | map(.id) | index($id) != null' "$TMP_DIR/body" >/dev/null ||
    fail "album grant did not return the photo"

PHOTO_UNLOCK="$(curl -fsS -X POST -H 'Content-Type: application/json' -d "{\"password\":\"$PASSWORD\"}" "$BASE/api/v2/explore/photos/$PHOTO_ID/unlock")"
PHOTO_GRANT="$(jq -r '.grant.token // empty' <<<"$PHOTO_UNLOCK")"
[[ "$PHOTO_GRANT" =~ ^[0-9a-f]{64}$ ]] || fail "photo unlock did not return a 256-bit grant"
[[ "$(jq -r '.unlocked // empty' <<<"$PHOTO_UNLOCK")" == true ]] ||
    fail "photo unlock did not confirm the unlocked state"
[[ -n "$(jq -r '.grant.expires_at // empty' <<<"$PHOTO_UNLOCK")" ]] ||
    fail "photo unlock did not return an expiry"
[[ "$(jq -r '.album_id // empty' <<<"$PHOTO_UNLOCK")" == "$ALBUM_ID" ]] ||
    fail "photo unlock returned the wrong album id"

DIRECT_ALBUM_UNLOCK="$(curl -fsS -X POST -H 'Content-Type: application/json' \
    -d "{\"password\":\"$PASSWORD\"}" "$BASE/api/v2/albums/$ALBUM_ID/unlock")"
DIRECT_ALBUM_GRANT="$(jq -r '.grant.token // empty' <<<"$DIRECT_ALBUM_UNLOCK")"
[[ "$DIRECT_ALBUM_GRANT" =~ ^[0-9a-f]{64}$ ]] ||
    fail "direct album unlock alias did not return a grant"
expect_status 200 -H "X-Album-Grant: $DIRECT_ALBUM_GRANT" \
    "$BASE/api/v2/albums/$ALBUM_ID/photos"
DIRECT_PHOTO_UNLOCK="$(curl -fsS -X POST -H 'Content-Type: application/json' \
    -d "{\"password\":\"$PASSWORD\"}" "$BASE/api/v2/photos/$PHOTO_ID/unlock")"
DIRECT_PHOTO_GRANT="$(jq -r '.grant.token // empty' <<<"$DIRECT_PHOTO_UNLOCK")"
[[ "$DIRECT_PHOTO_GRANT" =~ ^[0-9a-f]{64}$ ]] ||
    fail "direct photo unlock alias did not return a grant"
expect_status 200 -H "X-Album-Grant: $DIRECT_PHOTO_GRANT" \
    "$BASE/api/v2/photos/$PHOTO_ID"

OTHER_ALBUM="$(curl -fsS -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d "{\"name\":\"Other $STAMP\"}" "$BASE/api/v2/user/albums")"
OTHER_ALBUM_ID="$(jq -r '.id // empty' <<<"$OTHER_ALBUM")"
[[ -n "$OTHER_ALBUM_ID" ]] || fail "second album creation did not return id"
curl -fsS -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d '{"password":"other-secret"}' \
    "$BASE/api/v2/user/albums/$OTHER_ALBUM_ID/password" >/dev/null
expect_status 400 -H "X-Album-Grant: $ALBUM_GRANT" \
    "$BASE/api/v2/albums/$OTHER_ALBUM_ID/photos"

curl -fsS "$BASE/api/v2/explore/photos?search=protected-$STAMP" >"$TMP_DIR/explore.json"
jq -e --arg id "$PHOTO_ID" '[.data[].id] | index($id) == null' "$TMP_DIR/explore.json" >/dev/null ||
    fail "protected album photo leaked into explore"

curl -fsS "$BASE/api/v2/users/$USER_ID/photos" >"$TMP_DIR/user-photos.json"
jq -e --arg id "$PHOTO_ID" '[.data[].id] | index($id) == null' "$TMP_DIR/user-photos.json" >/dev/null ||
    fail "protected album photo leaked into public user photos"

WRONG_GRANT=0000000000000000000000000000000000000000000000000000000000000000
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
    expect_status 400 -H "X-Album-Grant: $WRONG_GRANT" "$BASE$path"
    grep -q '"message":"album password is incorrect"' "$TMP_DIR/body" ||
        fail "wrong grant did not return the expected error for $path"
    expect_status 400 -H 'X-Album-Grant: malformed' "$BASE$path"
    grep -q '"message":"album password is incorrect"' "$TMP_DIR/body" ||
        fail "malformed grant did not return the expected error for $path"
    expect_status 200 -H "X-Album-Grant: $PHOTO_GRANT" "$BASE$path"
done

curl -fsS -X PUT -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d '{"password":"replacement-secret"}' \
    "$BASE/api/v2/user/albums/$ALBUM_ID/password" >/dev/null
expect_status 400 -H "X-Album-Grant: $PHOTO_GRANT" "$BASE/api/v2/photos/$PHOTO_ID"
REPLACEMENT_UNLOCK="$(curl -fsS -X POST -H 'Content-Type: application/json' \
    -d '{"password":"replacement-secret"}' "$BASE/api/v2/explore/photos/$PHOTO_ID/unlock")"
REPLACEMENT_GRANT="$(jq -r '.grant.token // empty' <<<"$REPLACEMENT_UNLOCK")"
[[ "$REPLACEMENT_GRANT" =~ ^[0-9a-f]{64}$ ]] ||
    fail "replacement password did not issue a new grant"
expect_status 200 -H "X-Album-Grant: $REPLACEMENT_GRANT" "$BASE/api/v2/photos/$PHOTO_ID"

curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
    "$BASE/api/v2/user/albums/$ALBUM_ID/password" >/dev/null
curl -fsS "$BASE/api/v2/explore/photos?search=protected-$STAMP" >"$TMP_DIR/explore-after-clear.json"
jq -e --arg id "$PHOTO_ID" '.data | map(.id) | index($id) != null' \
    "$TMP_DIR/explore-after-clear.json" >/dev/null ||
    fail "photo did not return to explore after clearing the album password"

echo "Album password authorization checks passed"
