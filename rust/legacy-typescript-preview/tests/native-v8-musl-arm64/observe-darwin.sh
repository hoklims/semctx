#!/usr/bin/env bash
set -euo pipefail
[[ "${RUNNER_OS:-}/${RUNNER_ARCH:-}" == macOS/ARM64 && "$(uname -m)" == arm64 ]]
checkout="$(git rev-parse --show-toplevel)"
source_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
producer="$checkout/rust/legacy-typescript-preview"
attempt="$1"
mkdir "$attempt"
work="$attempt/work"
evidence="$attempt/evidence"
mkdir "$work" "$evidence"
cp -R "$source_dir/driver" "$work/driver"
driver="$work/driver"
mv "$driver/Cargo.toml.fixture" "$driver/Cargo.toml"
cp "$producer/producer-inputs" "$driver/producer-inputs"
python3 -B "$producer/tests/native-v8-windows/prepare-host-assets.py" "$producer" "$driver/host-assets"
frozen="$work/frozen"
bun "$checkout/scripts/build-legacy-typescript-preview.ts" "$checkout" "$frozen" --prepare-inputs
bun build "$source_dir/driver/dependency-free-claim-entry.ts" --target=node --format=esm \
  --external 'node:*' --external typescript --minify-whitespace --outfile "$frozen/dependency-free-claim-proof.js"
printf '%s  %s\n' "$(cat "$driver/dependency-free-claim-proof.sha256")" "$frozen/dependency-free-claim-proof.js" | shasum -a 256 -c

archive=librusty_v8_release_aarch64-apple-darwin.a.gz
binding=src_binding_release_aarch64-apple-darwin.rs
release=https://github.com/denoland/rusty_v8/releases/download/v158.0.0
icu_commit=2a51536dfb3b448bdf3dae70c782ea2879c90904
download=(curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --max-time 120)
"${download[@]}" --max-filesize 40540322 --output "$work/$archive" "$release/$archive"
"${download[@]}" --max-filesize 40250 --output "$work/$binding" "$release/$binding"
"${download[@]}" --max-filesize 15000000 --output "$work/icu.b64" \
  "https://chromium.googlesource.com/chromium/deps/icu/+/$icu_commit/common/icudtl.dat?format=TEXT"
base64 -D -i "$work/icu.b64" -o "$driver/icu78.dat"
[[ "$(stat -f %z "$work/$archive")" == 40540322 && "$(stat -f %z "$work/$binding")" == 40250 && "$(stat -f %z "$driver/icu78.dat")" == 10824576 ]]
shasum -a 256 -c <<PINS
203e881127da14e928f4fff6de5433bfd6c93519828ee9c822786836f63bc358  $work/$archive
07e8fec5079dd66884d089ee6b93b6348080267b822ab52b9f7b19fedff32dd7  $work/$binding
e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2  $driver/icu78.dat
PINS

target=aarch64-apple-darwin
target_dir="$work/witness-target"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
cargo fetch --locked --target "$target" --manifest-path "$driver/Cargo.toml"
cargo fetch --locked --target "$target" --manifest-path "$producer/Cargo.toml"
RUSTY_V8_ARCHIVE="$work/$archive" RUSTY_V8_SRC_BINDING_PATH="$work/$binding" \
  cargo build --offline --locked --target "$target" --manifest-path "$driver/Cargo.toml" --target-dir "$driver/target" --bin overlay
binary="$work/v8-overlay"
mv "$driver/target/$target/debug/overlay" "$binary"
cargo clean --manifest-path "$driver/Cargo.toml" --target-dir "$driver/target"
test "$(lipo "$binary" -archs)" = arm64
codesign --verify --strict "$binary"
otool -L "$binary" > "$evidence/loader.txt"
xcrun vtool -show-build "$binary" > "$evidence/minimum-os.txt"
shasum -a 256 "$binary" "$work/$archive" "$work/$binding" "$driver/icu78.dat" "$frozen/"* > "$evidence/inputs.sha256"
binary_sha="$(shasum -a 256 "$binary" | cut -d ' ' -f 1)"
cargo build --offline --locked --manifest-path "$producer/Cargo.toml" --target-dir "$target_dir" \
  --features macos-retained-launch-witness --example macos-retained-v8-launcher
for profile in zod sort hello; do
  fixture="$work/$profile"
  [[ "$profile" != zod ]] || fixture="$work/zod-validation-error"
  case_evidence="$evidence"
  if [[ "$profile" != zod ]]; then
    case_evidence="$evidence/$profile"
    mkdir "$case_evidence"
  fi
  bash "$source_dir/prepare-dependency-free-overlay.sh" "$checkout" "$fixture" "$profile"
  python3 -B "$source_dir/dependency-free-overlay.py" "$checkout" "$frozen" "$binary" "$target_dir" "$fixture" "$case_evidence" \
    "$target_dir/debug/examples/macos-retained-v8-launcher" "$binary_sha" "$profile"
done
signed_cdhash="$(codesign -d --verbose=4 "$binary" 2>&1 | sed -n 's/^CDHash=//p')"
[[ "$signed_cdhash" =~ ^[0-9a-f]{40}$ ]]
hello="$evidence/hello"
hello_pin="$(python3 -B -c 'import hashlib,json,sys; print(hashlib.sha256(json.load(open(sys.argv[1]))["overlay"]["metadata"].encode()).hexdigest())' "$hello/request.json")"
replay=("$target_dir/debug/examples/macos-retained-v8-launcher" "$binary" "$binary_sha"
  "$hello_pin" "$(cd -- "$work/hello" && pwd -P)" "$frozen" --publication-dto)
SEMCTX_DARWIN_WITNESS_CDHASH="$signed_cdhash" "${replay[@]}" < "$hello/request.json" \
  > "$hello/suspended-worker.stdout" 2> "$hello/suspended-worker.stderr"
cmp "$hello/worker.stdout" "$hello/suspended-worker.stdout"
if SEMCTX_DARWIN_WITNESS_CDHASH=0000000000000000000000000000000000000000 \
  "${replay[@]}" < "$hello/request.json" > "$hello/wrong-cdhash.stdout" 2> "$hello/wrong-cdhash.stderr"; then
  exit 1
fi
test ! -s "$hello/wrong-cdhash.stdout"
grep -Fq 'loaded CDHash refused' "$hello/wrong-cdhash.stderr"
printf '%s\n' "$signed_cdhash" > "$hello/suspended-worker.cdhash"
dependency_archive="$work/zod-4.6.7.tgz"
"${download[@]}" --max-filesize 2097152 --output "$dependency_archive" \
  https://registry.npmjs.org/zod/-/zod-4.6.7.tgz
python3 -B "$source_dir/zod-dependency-diagnostic.py" "$checkout" "$work/zod-validation-error" "$frozen" \
  "$binary" "$target_dir/debug/examples/macos-retained-v8-launcher" "$evidence" "$dependency_archive" "$binary_sha"
