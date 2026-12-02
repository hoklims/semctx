#!/bin/sh
set -eu

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ] || { [ "$#" -eq 4 ] && [ "$4" != "--app-first-index" ]; }; then
  printf '%s\n' 'expected <reference checkout> <private npm tarball> <new receipt directory> [--app-first-index]' >&2
  exit 2
fi
witness_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
mkdir "$3"
receipts=$(CDPATH='' cd -- "$3" && pwd -P)
export SEMCTX_ORIGINAL_CHECKOUT=$(CDPATH='' cd -- "$1" && pwd -P)
export SEMCTX_WITNESS_FIXTURE_ROOT="$receipts/repos"
export SEMCTX_WITNESS_DRIVER="$witness_dir/observe.ts"
export SEMCTX_WITNESS_BUN="${SEMCTX_WITNESS_BUN:-$(command -v bun)}"
if [ "${4:-}" = "--app-first-index" ]; then
  export SEMCTX_WITNESS_BINARY="$receipts/install/node_modules/.bin/semctx"
  export SEMCTX_WITNESS_MODE=app-first
else
  export SEMCTX_WITNESS_BINARY="$receipts/install/node_modules/.bin/semctx-rust-markdown-observe"
  export SEMCTX_WITNESS_MODE=
fi

npm install --offline --ignore-scripts --no-audit --no-fund --no-save --prefix "$receipts/install" "$2"
test -x "$SEMCTX_WITNESS_BINARY"
cat > "$receipts/original.sh" <<'WRAPPER'
#!/bin/sh
if [ -n "$SEMCTX_WITNESS_MODE" ]; then
  exec "$SEMCTX_WITNESS_BUN" "$SEMCTX_WITNESS_DRIVER" "$1" "" "$SEMCTX_WITNESS_MODE"
fi
exec "$SEMCTX_WITNESS_BUN" "$SEMCTX_WITNESS_DRIVER" "$1"
WRAPPER
cat > "$receipts/candidate.sh" <<'WRAPPER'
#!/bin/sh
if [ -n "$SEMCTX_WITNESS_MODE" ]; then
  exec "$SEMCTX_WITNESS_BUN" "$SEMCTX_WITNESS_DRIVER" "$1" "$SEMCTX_WITNESS_BINARY" "$SEMCTX_WITNESS_MODE"
fi
exec "$SEMCTX_WITNESS_BUN" "$SEMCTX_WITNESS_DRIVER" "$1" "$SEMCTX_WITNESS_BINARY"
WRAPPER
chmod +x "$receipts/original.sh" "$receipts/candidate.sh"
rust-anything app record "$receipts" --inputs "$witness_dir/inputs.jsonl" --no-traps --timeout 45 -- "$receipts/original.sh"
rust-anything app replay "$receipts" --build "$receipts/candidate.sh"
