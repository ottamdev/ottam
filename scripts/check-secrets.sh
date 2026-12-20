#!/usr/bin/env bash
# Refuses changes that add likely credentials (scripts/lib/check_secrets.py).
#
#   check-secrets.sh --staged      staged changes (pre-commit)
#   check-secrets.sh BASE HEAD     HEAD against its merge base with BASE (CI)
#
# CI is a backstop: by then the branch is already on GitHub, so a secret it
# finds must be rotated, not just removed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
exec python3 scripts/lib/check_secrets.py "$@"
