#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
set +e
cargo "$@"
status=$?
set -e

if [[ -z "${CI:-}" && "${SEMCTX_AUTO_PRUNE:-1}" != "0" ]] && command -v python3 >/dev/null 2>&1; then
  if [[ "$status" -eq 0 ]]; then
    python3 "$repo_root/scripts/prune-rust-target.py" --root "$repo_root" --keep-newest --cap-gb 4 >/dev/null 2>&1 || true
  else
    python3 "$repo_root/scripts/prune-rust-target.py" --root "$repo_root" --max-age-days 7 --cap-gb 4 >/dev/null 2>&1 || true
  fi
fi

exit "$status"
