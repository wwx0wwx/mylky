#!/usr/bin/env bash
set -euo pipefail

CORE="${ONEIMG_CORE:-http://127.0.0.1:18090}"
ADMIN="${ONEIMG_ADMIN:-http://127.0.0.1:5173}"
PUBLIC="${ONEIMG_PUBLIC:-http://127.0.0.1:3000}"

curl -fsS "$CORE/health" >/dev/null
curl -fsS "$CORE/api/v2/license/status" >/dev/null
curl -fsS "$CORE/api/v2/settings/public" >/dev/null
curl -fsS "$ADMIN/" >/dev/null
curl -fsS "$PUBLIC/" >/dev/null

echo "OneimgPro v2 cutover checks passed"

