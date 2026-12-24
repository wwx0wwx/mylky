#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"
REQUESTS="${ONEIMG_REQUESTS:-100}"
CONCURRENCY="${ONEIMG_CONCURRENCY:-10}"

seq "$REQUESTS" | xargs -P "$CONCURRENCY" -I{} \
    curl -fsS "$BASE/api/v2/explore/photos" -o /dev/null
echo "Performance smoke passed: $REQUESTS requests, concurrency $CONCURRENCY"
