#!/usr/bin/env bash
# Apply local patches that are not part of upstream master.
# Run from the repository root after `git pull` / branch switch.
set -euo pipefail
cd "$(dirname "$0")"

for p in patches/*.patch; do
    [ -e "$p" ] || { echo "no patches found"; exit 0; }
    if git apply --check --reverse "$p" 2>/dev/null; then
        echo "SKIP (already applied): $p"
    elif git apply --check "$p" 2>/dev/null; then
        git apply "$p"
        echo "APPLIED: $p"
    else
        echo "CONFLICT: $p does not apply cleanly — regenerate from working diff" >&2
        exit 1
    fi
done
