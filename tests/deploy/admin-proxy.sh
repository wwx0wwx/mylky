#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TEMPLATE="$ROOT/apps/admin/nginx/default.conf.template"
TMP_DIR="$(mktemp -d)"
MOCK_PID=""
NGINX_PID=""

cleanup() {
    set +e
    [[ -n "$NGINX_PID" ]] && kill "$NGINX_PID" >/dev/null 2>&1
    [[ -n "$MOCK_PID" ]] && kill "$MOCK_PID" >/dev/null 2>&1
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

command -v nginx >/dev/null ||
    { echo "nginx is required to run admin proxy regression" >&2; exit 1; }
command -v envsubst >/dev/null ||
    { echo "envsubst is required to run admin proxy regression" >&2; exit 1; }

read -r CORE_PORT ADMIN_PORT < <(python3 - <<'PY'
import socket

ports = []
for _ in range(2):
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    ports.append(sock.getsockname()[1])
    sock.close()
print(*ports)
PY
)

mkdir -p "$TMP_DIR/dist" "$TMP_DIR/client_body" "$TMP_DIR/proxy" \
    "$TMP_DIR/fastcgi" "$TMP_DIR/uwsgi" "$TMP_DIR/scgi"
printf '%s' 'admin shell' >"$TMP_DIR/dist/index.html"

cat >"$TMP_DIR/core.py" <<'PY'
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        payload = json.dumps(
            {
                "path": self.path,
                "host": self.headers.get("Host"),
                "forwarded_for": self.headers.get("X-Forwarded-For"),
            }
        ).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        self.rfile.read(length)
        self.do_GET()

    def log_message(self, *_args):
        pass


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
PY
python3 "$TMP_DIR/core.py" "$CORE_PORT" &
MOCK_PID=$!
for _ in $(seq 1 50); do
    if curl -fsS "http://127.0.0.1:$CORE_PORT/health" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

ONEIMG_CORE_URL="http://127.0.0.1:$CORE_PORT" \
ONEIMG_ADMIN_LISTEN_PORT="$ADMIN_PORT" \
ONEIMG_ADMIN_ROOT="$TMP_DIR/dist" \
envsubst '${ONEIMG_CORE_URL} ${ONEIMG_ADMIN_LISTEN_PORT} ${ONEIMG_ADMIN_ROOT}' \
    <"$TEMPLATE" >"$TMP_DIR/server.conf"

cat >"$TMP_DIR/nginx.conf" <<EOF
user root;
pid $TMP_DIR/nginx.pid;
error_log $TMP_DIR/error.log;
events {}
http {
    include /etc/nginx/mime.types;
    access_log off;
    client_body_temp_path $TMP_DIR/client_body;
    proxy_temp_path $TMP_DIR/proxy;
    fastcgi_temp_path $TMP_DIR/fastcgi;
    uwsgi_temp_path $TMP_DIR/uwsgi;
    scgi_temp_path $TMP_DIR/scgi;
    include $TMP_DIR/server.conf;
}
EOF

nginx -p "$TMP_DIR" -c "$TMP_DIR/nginx.conf" -t >/dev/null
nginx -p "$TMP_DIR" -c "$TMP_DIR/nginx.conf" -g 'daemon off;' \
    >"$TMP_DIR/nginx.log" 2>&1 &
NGINX_PID=$!

for _ in $(seq 1 50); do
    if curl -fsS "http://127.0.0.1:$ADMIN_PORT/" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

for path in "/api/v2/settings/public?x=1" "/internal/v1/admin/overview" "/uploads/example.png"; do
    response="$(curl -fsS "http://127.0.0.1:$ADMIN_PORT$path")"
    jq -e --arg path "$path" '.path == $path' <<<"$response" >/dev/null ||
        { echo "FAIL: admin proxy did not forward $path: $response" >&2; exit 1; }
    jq -e '.host == "127.0.0.1" and (.forwarded_for | length > 0)' <<<"$response" >/dev/null ||
        { echo "FAIL: admin proxy did not forward headers for $path: $response" >&2; exit 1; }
done

dd if=/dev/zero of="$TMP_DIR/upload.bin" bs=1M count=2 status=none
response="$(curl -fsS -X POST -F "file=@$TMP_DIR/upload.bin" \
    "http://127.0.0.1:$ADMIN_PORT/api/v2/user/photos/upload")"
jq -e '.path == "/api/v2/user/photos/upload"' <<<"$response" >/dev/null ||
    { echo "FAIL: admin proxy rejected a 2 MB upload: $response" >&2; exit 1; }

[[ "$(curl -fsS "http://127.0.0.1:$ADMIN_PORT/")" == "admin shell" ]] ||
    { echo "FAIL: admin index was not served" >&2; exit 1; }
[[ "$(curl -fsS "http://127.0.0.1:$ADMIN_PORT/client/route")" == "admin shell" ]] ||
    { echo "FAIL: admin SPA fallback was not served" >&2; exit 1; }

echo "Admin production proxy checks passed"
