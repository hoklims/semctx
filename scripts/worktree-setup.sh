#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

if [[ "${1:-}" == "--install-hooks" ]]; then
  git config --local core.hooksPath .githooks
  echo "[semctx:setup] configured core.hooksPath=.githooks"
fi

if command -v python3 >/dev/null 2>&1; then
  python3 "$repo_root/scripts/seed-rust-target.py" --root "$repo_root"
else
  echo "[semctx:seed] skipped: python3 not found on PATH" >&2
fi

if [[ ! -d "$repo_root/node_modules" ]] && command -v bun >/dev/null 2>&1; then
  bun install --frozen-lockfile
fi
