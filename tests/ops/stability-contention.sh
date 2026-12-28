#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

LOG_DIR="$(mktemp -d)"
trap 'rm -rf -- "$LOG_DIR"' EXIT

PORTS=(18291 18292 18293 18294 18295 18296 18297 18298)
PIDS=()
for index in "${!PORTS[@]}"; do
    port="${PORTS[$index]}"
    ONEIMG_STABILITY_PORT="$port" \
        tests/ops/stability-flow.sh >"$LOG_DIR/run-$port.log" 2>&1 &
    PIDS+=("$!")
done

status=0
for pid in "${PIDS[@]}"; do
    wait "$pid" || status=1
done

if (( status != 0 )); then
    for log in "$LOG_DIR"/*.log; do
        printf '%s\n' "===== $(basename "$log") =====" >&2
        cat "$log" >&2
    done
    printf 'FAIL: parallel SQLite stability runs failed\n' >&2
    exit 1
fi

printf 'Parallel SQLite stability runs passed (%s workers)\n' "${#PORTS[@]}"
