#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18110}"
PUBLIC_BASE="${ONEIMG_PUBLIC_BASE:-http://127.0.0.1:18112}"
ADMIN_EMAIL="${ONEIMG_ADMIN_EMAIL:-admin@lkrs.local}"
ADMIN_PASSWORD="${ONEIMG_ADMIN_PASSWORD:-OneimgProTest!2026}"
MOCK_HOST="${ONEIMG_MOCK_HOST:-172.17.0.1}"
MOCK_PORT="${ONEIMG_MOCK_PORT:-18131}"
ACO_BASE="${ACO_BASE:-}"

TMP_DIR="$(mktemp -d)"
MOCK_PID=""
TOKEN=""
PHOTO_ID=""
ALBUM_ID=""
AI_DRIVER_ID=""
PAYMENT_DRIVER_ID=""
PLAN_ID=""
ORDER_ID=""
EXPORT_ID=""

cleanup() {
    set +e
    if [[ -n "$TOKEN" ]]; then
        [[ -n "$EXPORT_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/api/v2/user/exports/$EXPORT_ID" >/dev/null 2>&1
        [[ -n "$ORDER_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/api/v2/user/orders/$ORDER_ID" >/dev/null 2>&1
        [[ -n "$PHOTO_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/api/v2/user/photos/$PHOTO_ID" >/dev/null 2>&1
        [[ -n "$ALBUM_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/api/v2/user/albums/$ALBUM_ID" >/dev/null 2>&1
        [[ -n "$AI_DRIVER_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/internal/v1/admin/ai-drivers/$AI_DRIVER_ID" >/dev/null 2>&1
        [[ -n "$PAYMENT_DRIVER_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/internal/v1/admin/payment-drivers/$PAYMENT_DRIVER_ID" >/dev/null 2>&1
        [[ -n "$PLAN_ID" ]] && curl -fsS -X DELETE -H "Authorization: Bearer $TOKEN" \
            "$BASE/internal/v1/admin/plans/$PLAN_ID" >/dev/null 2>&1
    fi
    [[ -n "$MOCK_PID" ]] && kill "$MOCK_PID" >/dev/null 2>&1
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

pass() {
    echo "PASS: $*"
}

status_of() {
    curl -sS -o "$TMP_DIR/response" -w '%{http_code}' "$@"
}

api() {
    curl -fsS -H "Authorization: Bearer $TOKEN" -H 'Accept: application/json' "$@"
}

wait_for_status() {
    local url="$1"
    local expected="$2"
    local field="${3:-status}"
    local deadline=$((SECONDS + 45))
    while (( SECONDS < deadline )); do
        local body
        body="$(api "$url")"
        local value
        value="$(jq -r ".${field} // empty" <<<"$body")"
        if [[ "$value" == "$expected" ]]; then
            echo "$body"
            return 0
        fi
        if [[ "$value" == "failed" ]]; then
            echo "$body" >&2
            return 1
        fi
        sleep 1
    done
    return 1
}

echo "== Login =="
LOGIN="$(curl -fsS -H 'Content-Type: application/json' -H 'Accept: application/json' \
    -d "$(jq -cn --arg email "$ADMIN_EMAIL" --arg password "$ADMIN_PASSWORD" \
        '{email:$email,password:$password}')" \
    "$BASE/api/v2/auth/login")"
TOKEN="$(jq -r '.token // empty' <<<"$LOGIN")"
[[ -n "$TOKEN" ]] || fail "login did not return a token"
pass "admin login"

echo "== Accept compatibility =="
for accept in "__missing__" "application/json" "text/html" "*/*"; do
    if [[ "$accept" == "__missing__" ]]; then
        code="$(status_of -H 'Accept:' "$BASE/api/v2/user/profile")"
    else
        code="$(status_of -H "Accept: $accept" "$BASE/api/v2/user/profile")"
    fi
    [[ "$code" == "401" ]] || fail "Accept=$accept expected 401, got $code"
    jq -e '.message == "unauthorized"' "$TMP_DIR/response" >/dev/null ||
        fail "Accept=$accept did not return JSON error"
    pass "Accept=$accept returns JSON"
done

if [[ -n "$ACO_BASE" ]]; then
    code="$(status_of -H 'Accept:' "$ACO_BASE/api/v2/user/profile")"
    [[ "$code" == "401" ]] || fail "AcoFork missing Accept expected 401, got $code"
    jq -e '.message // .status' "$TMP_DIR/response" >/dev/null ||
        fail "AcoFork missing Accept did not return JSON"
    pass "AcoFork missing Accept returns JSON"
fi

echo "== Fixture photo =="
printf '%s' 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC' |
    base64 -d >"$TMP_DIR/tiny.png"
PHOTO="$(curl -fsS -H "Authorization: Bearer $TOKEN" -H 'Accept: application/json' \
    -F "file=@$TMP_DIR/tiny.png;type=image/png" "$BASE/api/v2/user/photos/upload")"
PHOTO_ID="$(jq -r '.id // empty' <<<"$PHOTO")"
[[ -n "$PHOTO_ID" ]] || fail "photo upload did not return an id"
pass "photo upload"

echo "== Album password API and UI =="
ALBUM="$(api -H 'Content-Type: application/json' \
    -d "$(jq -cn --arg name "verify-album-$(date +%s)" '{name:$name}')" \
    "$BASE/api/v2/user/albums")"
ALBUM_ID="$(jq -r '.id // empty' <<<"$ALBUM")"
[[ -n "$ALBUM_ID" ]] || fail "album creation did not return an id"
api -X PUT -H 'Content-Type: application/json' \
    -d '{"password":"verify-album-password"}' \
    "$BASE/api/v2/user/albums/$ALBUM_ID/password" >/dev/null
api -H 'Content-Type: application/json' \
    -d "$(jq -cn --arg id "$PHOTO_ID" '{photo_ids:[$id]}')" \
    "$BASE/api/v2/user/albums/$ALBUM_ID/photos" >/dev/null

code="$(status_of "$BASE/api/v2/albums/$ALBUM_ID/photos")"
[[ "$code" == "400" ]] || fail "protected album without password expected 400, got $code"
code="$(status_of -X POST -H 'Content-Type: application/json' \
    -d '{"password":"wrong"}' \
    "$BASE/api/v2/explore/albums/$ALBUM_ID/unlock")"
[[ "$code" == "400" ]] || fail "album unlock with wrong password expected 400, got $code"

ALBUM_GRANT=""
for unlock_path in \
    "/api/v2/explore/albums/$ALBUM_ID/unlock" \
    "/api/v2/albums/$ALBUM_ID/unlock" \
    "/api/v2/explore/photos/$PHOTO_ID/unlock" \
    "/api/v2/photos/$PHOTO_ID/unlock"; do
    code="$(status_of -X POST -H 'Content-Type: application/json' \
        -d '{"password":"verify-album-password"}' "$BASE$unlock_path")"
    [[ "$code" == "200" ]] || fail "$unlock_path expected 200, got $code"
    jq -e --arg album_id "$ALBUM_ID" '
        .album_id == $album_id and
        .unlocked == true and
        ((.grant.token // "") | test("^[0-9a-f]{64}$")) and
        ((.grant.expires_at // "") | length > 0)
    ' "$TMP_DIR/response" >/dev/null ||
        fail "$unlock_path did not return a complete album grant"
    if [[ -z "$ALBUM_GRANT" ]]; then
        ALBUM_GRANT="$(jq -r '.grant.token // empty' "$TMP_DIR/response")"
    fi
done

code="$(status_of -H "X-Album-Grant: $ALBUM_GRANT" \
    "$BASE/api/v2/albums/$ALBUM_ID/photos")"
[[ "$code" == "200" ]] || fail "protected album with grant expected 200, got $code"
jq -e '.data | length >= 1' "$TMP_DIR/response" >/dev/null ||
    fail "protected album did not return its photo"
code="$(status_of -H 'X-Album-Grant: 0000000000000000000000000000000000000000000000000000000000000000' \
    "$BASE/api/v2/albums/$ALBUM_ID/photos")"
[[ "$code" == "400" ]] || fail "protected album with wrong grant expected 400, got $code"
pass "album password API"

UI_HTML="$(curl -fsS "$PUBLIC_BASE/albums/$ALBUM_ID")"
grep -q 'album-password' <<<"$UI_HTML" ||
    fail "album UI did not render the password form"
grep -q '相册密码' <<<"$UI_HTML" ||
    fail "album UI did not render the password label"
pass "album password UI"

echo "== AI multimodal request =="
AI_LOG="$TMP_DIR/ai-request.json"
python3 - "$MOCK_PORT" "$AI_LOG" <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port = int(sys.argv[1])
log_path = sys.argv[2]

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        body = self.rfile.read(length)
        with open(log_path, "wb") as output:
            output.write(body)
        payload = json.dumps({
            "choices": [{"message": {"content": "mock-vision-ok"}}]
        }).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_args):
        pass

ThreadingHTTPServer(("0.0.0.0", port), Handler).serve_forever()
PY
MOCK_PID=$!
for _ in $(seq 1 50); do
    if curl -fsS "http://127.0.0.1:$MOCK_PORT/health" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

AI_DRIVER="$(api -H 'Content-Type: application/json' \
    -d "$(jq -cn --arg name "verify-ai-$(date +%s)" \
        --arg endpoint "http://$MOCK_HOST:$MOCK_PORT/v1" \
        '{name:$name,driver:"http",config:{endpoint:$endpoint,api_key:"test",model:"mock-vision"}}')" \
    "$BASE/internal/v1/admin/ai-drivers")"
AI_DRIVER_ID="$(jq -r '.id // empty' <<<"$AI_DRIVER")"
[[ -n "$AI_DRIVER_ID" ]] || fail "AI driver creation did not return an id"
AI_TASK="$(api -H 'Content-Type: application/json' -d '{"kind":"describe"}' \
    "$BASE/api/v2/user/photos/$PHOTO_ID/ai")"
AI_TASK_ID="$(jq -r '.id // empty' <<<"$AI_TASK")"
[[ -n "$AI_TASK_ID" ]] || fail "AI task creation did not return an id"
wait_for_status "$BASE/api/v2/user/ai-tasks/$AI_TASK_ID" "completed" >/dev/null ||
    fail "AI task did not complete"
grep -q '"type"[[:space:]]*:[[:space:]]*"image_url"' "$AI_LOG" ||
    fail "AI request did not include image_url content"
grep -q 'data:image/png;base64,' "$AI_LOG" ||
    fail "AI request did not include a PNG data URL"
pass "AI multimodal request"

echo "== Streaming ZIP export =="
EXPORT="$(api -H 'Content-Type: application/json' -d '{"format":"zip"}' \
    "$BASE/api/v2/user/exports")"
EXPORT_ID="$(jq -r '.id // empty' <<<"$EXPORT")"
[[ -n "$EXPORT_ID" ]] || fail "export creation did not return an id"
wait_for_status "$BASE/api/v2/user/exports/$EXPORT_ID" "completed" >/dev/null ||
    fail "ZIP export did not complete"
api "$BASE/api/v2/user/exports/$EXPORT_ID/download" >"$TMP_DIR/export.zip"
python3 - "$TMP_DIR/export.zip" <<'PY'
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as archive:
    names = archive.namelist()
    if not names:
        raise SystemExit("empty zip")
    if archive.testzip() is not None:
        raise SystemExit("corrupt zip")
print("zip entries:", len(names))
PY
pass "ZIP export download and integrity"

if [[ -f crates/core/src/worker.rs ]]; then
    if rg -q 'ZipWriter::new\(Cursor' crates/core/src/worker.rs; then
        fail "worker still builds ZIP archives in a Cursor<Vec<u8>>"
    fi
    pass "ZIP writer is not memory-backed"
fi

echo "== Payment callback HMAC =="
PLAN="$(api -H 'Content-Type: application/json' \
    -d "$(jq -cn --arg name "verify-plan-$(date +%s)" \
        '{name:$name,price_cents:100,capacity_bytes:1048576,duration_days:1}')" \
    "$BASE/internal/v1/admin/plans")"
PLAN_ID="$(jq -r '.id // empty' <<<"$PLAN")"
[[ -n "$PLAN_ID" ]] || fail "plan creation did not return an id"
ORDER="$(api -H 'Content-Type: application/json' \
    -d "$(jq -cn --arg plan_id "$PLAN_ID" '{plan_id:$plan_id}')" \
    "$BASE/api/v2/user/orders")"
ORDER_ID="$(jq -r '.id // empty' <<<"$ORDER")"
[[ -n "$ORDER_ID" ]] || fail "order creation did not return an id"

PAYMENT_SECRET="verify-payment-secret"
PAYMENT_NAME="verify-pay-$(date +%s)"
PAYMENT_DRIVER="$(api -H 'Content-Type: application/json' \
    -d "$(jq -cn --arg name "$PAYMENT_NAME" --arg secret "$PAYMENT_SECRET" \
        '{name:$name,driver:"verify_http",config:{endpoint:"http://127.0.0.1:1/pay",webhook_secret:$secret}}')" \
    "$BASE/internal/v1/admin/payment-drivers")"
PAYMENT_DRIVER_ID="$(jq -r '.id // empty' <<<"$PAYMENT_DRIVER")"
[[ -n "$PAYMENT_DRIVER_ID" ]] || fail "payment driver creation did not return an id"

PAYLOAD_FILE="$TMP_DIR/payment-callback.json"
jq -cn --arg order_id "$ORDER_ID" --arg provider "$PAYMENT_NAME" \
    --arg transaction_id "verify-tx-$(date +%s)" \
    --argjson amount_cents 100 \
    '{order_id:$order_id,provider:$provider,transaction_id:$transaction_id,status:"succeeded",amount_cents:$amount_cents}' \
    >"$PAYLOAD_FILE"

code="$(status_of -H 'Content-Type: application/json' \
    --data-binary "@$PAYLOAD_FILE" "$BASE/api/v2/payments/callback")"
[[ "$code" == "400" ]] || fail "payment callback without signature expected 400, got $code"

code="$(status_of -H 'Content-Type: application/json' \
    -H 'x-signature: sha256=deadbeef' \
    --data-binary "@$PAYLOAD_FILE" "$BASE/api/v2/payments/callback")"
[[ "$code" == "401" ]] || fail "payment callback with wrong signature expected 401, got $code"

SIGNATURE="$(openssl dgst -sha256 -hmac "$PAYMENT_SECRET" "$PAYLOAD_FILE" | awk '{print $NF}')"
code="$(status_of -H 'Content-Type: application/json' \
    -H "x-signature: sha256=$SIGNATURE" \
    --data-binary "@$PAYLOAD_FILE" "$BASE/api/v2/payments/callback")"
[[ "$code" == "200" ]] || fail "payment callback with valid signature expected 200, got $code"
jq -e '.order.status == "paid"' "$TMP_DIR/response" >/dev/null ||
    fail "valid payment callback did not mark the order paid"
code="$(status_of -H 'Content-Type: application/json' \
    -H "x-signature: sha256=$SIGNATURE" \
    --data-binary "@$PAYLOAD_FILE" "$BASE/api/v2/payments/callback")"
[[ "$code" == "200" ]] || fail "duplicate payment callback expected 200, got $code"
jq -e '.idempotent == true' "$TMP_DIR/response" >/dev/null ||
    fail "duplicate payment callback was not idempotent"
pass "payment callback HMAC"

echo "All v2.4.3 regression checks passed."
