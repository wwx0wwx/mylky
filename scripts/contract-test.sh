#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
PHP_BASE="${ONEIMG_PHP_BASE:-}"

check() {
    local method="$1"
    local path="$2"
    local expected="$3"
    local actual
    actual=$(curl -sS -o /tmp/oneimg-contract-response.json -w '%{http_code}' \
        -X "$method" "$BASE$path" -H 'Accept: application/json')
    if [[ "$actual" != "$expected" ]]; then
        echo "FAIL $method $path: expected $expected, got $actual" >&2
        cat /tmp/oneimg-contract-response.json >&2
        exit 1
    fi
    echo "PASS $method $path ($actual)"
}

check GET /health 200
check GET /api/v2/license 200
check GET /api/v2/configs 200
check GET /api/v2/check-installation 200
check GET /api/v2/plans 200
check GET /api/v2/explore/photos 200

if [[ -n "$PHP_BASE" ]]; then
    for path in /api/v2/license /api/v2/configs /api/v2/check-installation; do
        rust_status=$(curl -sS -o /dev/null -w '%{http_code}' "$BASE$path")
        php_status=$(curl -sS -o /dev/null -w '%{http_code}' "$PHP_BASE$path")
        if [[ "$rust_status" != "$php_status" ]]; then
            echo "FAIL PHP/Rust status mismatch for $path: $php_status != $rust_status" >&2
            exit 1
        fi
        echo "PASS PHP/Rust $path ($rust_status)"
    done
fi

echo "Contract checks passed."
