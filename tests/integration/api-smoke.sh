#!/usr/bin/env bash
set -euo pipefail

ONEIMG_BASE="${ONEIMG_BASE:-http://127.0.0.1:18090}" \
    scripts/contract-test.sh
