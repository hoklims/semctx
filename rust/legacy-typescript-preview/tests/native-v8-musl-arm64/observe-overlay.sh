#!/usr/bin/env bash
set -euo pipefail

work="$1"
evidence="$2"
builder="$3"
old_userspace="$4"
archive_name="$5"
bindings_name="$6"
checkout="$(git rev-parse --show-toplevel)"
source_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
producer="$checkout/rust/legacy-typescript-preview"
frozen="$work/frozen"
assets="$work/driver/host-assets"
probe="$work/overlay"
fixture="$work/ts-extras"
head=3ad702542b620506aef816470dda55973d222e3d
overlay_evidence="$evidence/overlay"
mkdir -- "$overlay_evidence"

bun install --frozen-lockfile --ignore-scripts
bun "$checkout/scripts/build-legacy-typescript-preview.ts" "$checkout" "$frozen" --prepare-inputs
if [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 ]]; then
  proof="$frozen/dependency-free-claim-proof.js"
  bun build "$source_dir/driver/dependency-free-claim-entry.ts" \
    --target=node --format=esm --external 'node:*' --external typescript --minify-whitespace --outfile "$proof"
  printf '%s  %s\n' "$(cat "$source_dir/driver/dependency-free-claim-proof.sha256")" "$proof" | sha256sum --check
fi
compiler="$(bun -e 'console.log(Bun.resolveSync("typescript", process.argv.at(-1)))' "$checkout/packages/ts-analyzer/src")"
cp -- "$producer/producer-inputs" "$work/driver/producer-inputs"
python3 "$source_dir/prepare-posix-overlay.py" "$producer/tests/native-v8-windows" "$probe"
python3 "$probe/prepare-host-assets.py" "$producer" "$assets"
python3 "$probe/overlay.py" --acquire
git -c maintenance.auto=false init -q --template= "$fixture"
git -C "$fixture" -c maintenance.auto=false -c transfer.fsckObjects=true fetch --depth=1 --no-tags https://github.com/sindresorhus/ts-extras.git "$head"
git -C "$fixture" -c maintenance.auto=false -c core.autocrlf=false checkout --detach --quiet FETCH_HEAD
test "$(git -C "$fixture" rev-parse --verify HEAD)" = "$head"
mkdir -p -- "$fixture/.git/info" "$fixture/.semctx"
cp -- "$checkout/packages/core/src/config-defaults-v1.json" "$fixture/.semctx/config.json"
printf '\n.semctx/\n' >> "$fixture/.git/info/exclude"

docker run --rm --pull=never --platform linux/arm64 --network=none --read-only --tmpfs /tmp \
  --mount "type=bind,src=$work,dst=/work" --workdir /work/driver -e CARGO_HOME=/work/cache \
  -e "RUSTY_V8_ARCHIVE=/work/$archive_name" -e "RUSTY_V8_SRC_BINDING_PATH=/work/$bindings_name" \
  -e 'RUSTFLAGS=-C target-feature=+crt-static' "$builder" sh -ec '
  compiler_runtime=$(cc -print-libgcc-file-name)
  cargo rustc --locked --offline --release --target aarch64-unknown-linux-musl --bin overlay -- -C "link-arg=$compiler_runtime"
  cp target/aarch64-unknown-linux-musl/release/overlay /work/payload/v8-overlay
'
built="$work/payload/v8-overlay"
binary_sha="$(sha256sum "$built" | cut -d ' ' -f 1)"
mkdir -p -- "$work/package-stage/libexec"
install -m 0555 -- "$built" "$work/package-stage/libexec/v8-overlay"
mv -- "$work/package-stage" "$work/private-worker-package"
binary="$work/private-worker-package/libexec/v8-overlay"
printf '%s  %s\n' "$binary_sha" "$binary" | sha256sum --check
readelf -h -l -d -V "$binary" > "$overlay_evidence/elf.txt"
grep -Eq 'Machine:[[:space:]]+AArch64' "$overlay_evidence/elf.txt"
if grep -Eq '(^[[:space:]]+INTERP|\(NEEDED\)|GLIBC_)' "$overlay_evidence/elf.txt"; then
  echo 'Unexpected dynamic loader dependency' >&2
  exit 1
fi
sha256sum "$binary" "$frozen/"* "$assets/"* "$probe/inventory.json" > "$overlay_evidence/inputs.sha256"
SEMCTX_MUSL_TS_PUBLICATION_DTO=0 python3 "$source_dir/run-overlay.py" \
  "$checkout" "$frozen" "$fixture" "$compiler" "$probe" "$binary" "$overlay_evidence" "$old_userspace" "$binary_sha"
publication_evidence="$evidence/publication-dto"
mkdir -- "$publication_evidence"
shadow_features=native-only
if [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 ]]; then
  shadow_features+=,typescript-v8-overlay-shadow-witness
fi
SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
  cargo build --locked --manifest-path "$checkout/rust/app/Cargo.toml" --target-dir "$work/shadow-target" \
  --features "$shadow_features" --example typescript_overlay_shadow
SEMCTX_MUSL_TS_PUBLICATION_DTO=1 SEMCTX_MUSL_TS_HELD_CAPTURE=1 SEMCTX_MUSL_TS_PHYSICAL_CAPTURE=1 \
  SEMCTX_MUSL_TS_SQLITE_SHADOW="$work/shadow-target/debug/examples/typescript_overlay_shadow" \
  python3 -B "$source_dir/run-overlay.py" \
  "$checkout" "$frozen" "$fixture" "$compiler" "$probe" "$binary" "$publication_evidence" "$old_userspace" "$binary_sha"

if [[ "${SEMCTX_MUSL_TS_RECORD_CLI:-0}" == 1 ]]; then
  [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 && "${SEMCTX_MUSL_TS_RECORD_SHADOW:-0}" == 1 ]]
  test -s "$publication_evidence/receipt.json"
  test -s "$publication_evidence/stock-v3.json"
  worker_length="$(stat -c %s "$binary")"
  SEMCTX_PRIVATE_V8_WORKER_SHA256="$binary_sha" \
    SEMCTX_PRIVATE_V8_WORKER_LENGTH="$worker_length" \
    SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
    cargo build --offline --locked --manifest-path "$checkout/rust/app/Cargo.toml" \
      --target-dir "$work/shadow-target" --features "$shadow_features" --bin semctx
  bundle="$work/private-worker-package"
  ln -- "$work/shadow-target/debug/semctx" "$bundle/semctx"
  mkdir -- "$bundle/libexec/v8-inputs"
  ln -- "$frozen/"{analyzer.js,sdk.json,typescript.js} "$probe/inventory.json" "$bundle/libexec/v8-inputs"
  cli_evidence="$evidence/record-cli"
  mkdir -- "$cli_evidence"
  sha256sum "$bundle/semctx" "$binary" "$bundle/libexec/v8-inputs/"* > "$cli_evidence/package.sha256"
  python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$fixture" "$publication_evidence" "$cli_evidence"
fi

if [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 ]]; then
  zod_fixture="$work/zod-validation-error"
  zod_head=bc85638ef017bd7561b2b6332c54492cace2d69e
  zod_evidence="$evidence/dependency-free-overlay"
  mkdir -- "$zod_evidence"
  git -c maintenance.auto=false init -q --template= "$zod_fixture"
  git -C "$zod_fixture" -c maintenance.auto=false -c transfer.fsckObjects=true fetch --depth=1 --no-tags https://github.com/causaly/zod-validation-error.git "$zod_head"
  git -C "$zod_fixture" -c maintenance.auto=false -c core.autocrlf=false checkout --detach --quiet FETCH_HEAD
  test "$(git -C "$zod_fixture" rev-parse --verify HEAD)" = "$zod_head"
  mkdir -p -- "$zod_fixture/.git/info" "$zod_fixture/.semctx"
  printf '\n.semctx/\n' >> "$zod_fixture/.git/info/exclude"
  python3 -B - "$checkout/packages/core/src/config-defaults-v1.json" "$zod_fixture/.semctx/config.json" <<'PYCONFIG'
import json
from pathlib import Path
import sys

config = json.loads(Path(sys.argv[1]).read_bytes())
config['include'] = ['lib/**/*.ts']
Path(sys.argv[2]).write_text(json.dumps(config) + '\n', encoding='utf-8')
PYCONFIG
  python3 -B "$source_dir/dependency-free-overlay.py" \
    "$checkout" "$frozen" "$binary" "$work/shadow-target" "$zod_fixture" "$zod_evidence" "$old_userspace" "$binary_sha"
fi
