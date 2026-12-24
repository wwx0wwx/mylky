#!/usr/bin/env bash
set -euo pipefail

BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}"

curl -fsS "$BASE/health"
echo
curl -fsS "$BASE/api/v2/license/status"
echo
curl -fsS "$BASE/api/v2/settings/public"
echo

