#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"
PORT="${ONEIMG_MIGRATION_PORT:-18191}"
TMP_DIR="$(mktemp -d)"
CORE_PID=""
SCHEDULER_PID=""

cleanup() {
    local status=$?
    trap - EXIT
    set +e
    if [[ -n "$CORE_PID" ]]; then kill "$CORE_PID" 2>/dev/null; wait "$CORE_PID" 2>/dev/null; fi
    if [[ -n "$SCHEDULER_PID" ]]; then kill "$SCHEDULER_PID" 2>/dev/null; wait "$SCHEDULER_PID" 2>/dev/null; fi
    if [[ "${ONEIMG_KEEP_TMP:-0}" != 1 ]]; then
        python3 - "$TMP_DIR" <<'PY'
import shutil
import sys
shutil.rmtree(sys.argv[1], ignore_errors=True)
PY
    fi
    exit "$status"
}
trap cleanup EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

cargo build -p oneimg-core
for attempt in 1 2 3; do
    WORK_DIR="$TMP_DIR/attempt-$attempt"
    mkdir -p "$WORK_DIR/uploads"
    if [[ -n "${ONEIMG_MIGRATION_BASE_DB:-}" ]]; then
        cp "$ONEIMG_MIGRATION_BASE_DB" "$WORK_DIR/oneimg.db"
    else
        python3 - "$WORK_DIR/oneimg.db" <<'PY'
import pathlib
import sys
pathlib.Path(sys.argv[1]).touch()
PY
    fi
    ONEIMG_DATABASE_URL="sqlite://$WORK_DIR/oneimg.db" ONEIMG_UPLOAD_DIR="$WORK_DIR/uploads" \
        ONEIMG_BIND_ADDR="127.0.0.1:$PORT" ONEIMG_PUBLIC_BASE_URL="http://127.0.0.1:$PORT" \
        "$ROOT/target/debug/oneimg-core" >"$WORK_DIR/core.log" 2>&1 &
    CORE_PID=$!
    ONEIMG_DATABASE_URL="sqlite://$WORK_DIR/oneimg.db" ONEIMG_UPLOAD_DIR="$WORK_DIR/uploads" \
        "$ROOT/target/debug/oneimg-scheduler" >"$WORK_DIR/scheduler.log" 2>&1 &
    SCHEDULER_PID=$!
    ready=0
    for _ in $(seq 1 150); do
        if curl -fsS --max-time 1 "http://127.0.0.1:$PORT/ready" >/dev/null 2>&1; then
            ready=1
            break
        fi
        if ! kill -0 "$CORE_PID" 2>/dev/null || ! kill -0 "$SCHEDULER_PID" 2>/dev/null; then
            break
        fi
        sleep 0.1
    done
    if [[ "$ready" != 1 ]] || ! kill -0 "$SCHEDULER_PID" 2>/dev/null; then
        cat "$WORK_DIR/core.log" "$WORK_DIR/scheduler.log" >&2
        fail "concurrent migration attempt $attempt failed"
    fi
    kill "$CORE_PID" "$SCHEDULER_PID"
    wait "$CORE_PID" 2>/dev/null || true
    wait "$SCHEDULER_PID" 2>/dev/null || true
    CORE_PID=""
    SCHEDULER_PID=""
    printf 'concurrent migration attempt %s passed\n' "$attempt"
done
