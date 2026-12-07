#!/usr/bin/env bash
set -euo pipefail
case "${RUNNER_OS:-}/${RUNNER_ARCH:-}/$(uname -m)" in
  macOS/ARM64/arm64)
    machine=arm64
    target=aarch64-apple-darwin
    archive_bytes=40540322
    archive_sha=203e881127da14e928f4fff6de5433bfd6c93519828ee9c822786836f63bc358
    ;;
  macOS/X64/x86_64)
    machine=x86_64
    target=x86_64-apple-darwin
    archive_bytes=40878976
    archive_sha=312b86da0a79c401a8091a71ab00b08fb9b483e72ad17107e67d647b7468284e
    ;;
  *) exit 1 ;;
esac
closed_auto="${SEMCTX_DARWIN_TS_CLOSED_AUTO_RECORD:-0}"
intel_stripped="${SEMCTX_DARWIN_TS_INTEL_STRIPPED_WORKER:-0}"
if [[ "$intel_stripped" == 1 ]]; then
  test "$machine" = x86_64
  test "$closed_auto" = 1
  translated="$(/usr/bin/arch -x86_64 /usr/sbin/sysctl -in sysctl.proc_translated)"
  case "$translated" in
    ""|0) ;;
    *) printf '%s\n' 'Intel V8 worker requires native execution' >&2; exit 1 ;;
  esac
fi
flat_record="${SEMCTX_DARWIN_TS_FLAT_RECORD:-0}"
if [[ "$flat_record" == 1 ]]; then
  test "$machine" = arm64
fi
flat_test_record="${SEMCTX_DARWIN_TS_FLAT_TEST_RECORD:-0}"
flat_test_ordinary="${SEMCTX_DARWIN_TS_FLAT_TEST_ORDINARY_RECORD:-0}"
if [[ "$flat_test_ordinary" == 1 ]]; then
  test "$flat_test_record" = 1
fi
if [[ "$flat_test_record" == 1 ]]; then
  [[ "$machine" == arm64 && "${SEMCTX_DARWIN_TS_FLAT_DEPENDENCY_WITNESS:-0}" == 1 ]]
fi
closed_auto_npm="${SEMCTX_DARWIN_TS_CLOSED_AUTO_NPM:-0}"
product_prebuild="${SEMCTX_DARWIN_V8_PRODUCT_PREBUILD:-}"
if [[ -n "$product_prebuild" ]]; then
  if [[ "$machine" != arm64 ]]; then
    test "$intel_stripped" = 1
  fi
  test "$closed_auto" = 1
  test "$closed_auto_npm" = 0
fi
if [[ "$closed_auto_npm" == 1 ]]; then
  test "$machine" = arm64
  test "$closed_auto" = 1
  test "$(node --version)" = v22.12.0
  test "$(npm --version)" = 10.9.0
fi
test "$(rustc -vV | sed -n 's/^host: //p')" = "$target"
test "$(bun -p 'process.platform + "/" + process.arch')" = "darwin/$(if [[ "$machine" == arm64 ]]; then printf arm64; else printf x64; fi)"
checkout="$(git rev-parse --show-toplevel)"
if [[ "$intel_stripped" == 1 ]]; then
  intel_source_head="$(git -C "$checkout" --no-replace-objects rev-parse --verify HEAD)"
  intel_source_tree="$(git -C "$checkout" --no-replace-objects rev-parse --verify "$intel_source_head^{tree}")"
fi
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

if [[ "$machine" == arm64 || "$closed_auto" == 1 ]]; then
  closed_proof="$frozen/closed-claimless-proof.js"
  bun build "$source_dir/driver/closed-claimless-proof-entry.ts" --target=node --format=esm \
    --external 'node:*' --external typescript --minify-whitespace --outfile "$closed_proof"
  printf '%s  %s\n' "$(cat "$driver/closed-claimless-proof.sha256")" "$closed_proof" | shasum -a 256 -c
  if [[ "${SEMCTX_DARWIN_TS_INSTALLED_ZOD_WITNESS:-0}" == 1 ]]; then
    installed_zod_proof="$frozen/installed-zod-claim-proof.js"
    bun build "$source_dir/driver/installed-zod-claim-entry.ts" --target=node --format=esm \
      --external 'node:*' --external typescript --minify-whitespace --outfile "$installed_zod_proof"
    printf '%s  %s\n' "$(cat "$driver/installed-zod-claim-proof.sha256")" "$installed_zod_proof" | shasum -a 256 -c
  fi
  if [[ "${SEMCTX_DARWIN_TS_CLOSED_DIRECT_TYPES_RECORD:-0}" == 1 || "$closed_auto" == 1 ]]; then
    direct_proof="$frozen/closed-direct-types-proof.js"
    bun build "$source_dir/driver/closed-direct-types-proof-entry.ts" --target=node --format=esm \
      --external 'node:*' --external typescript --minify-whitespace --outfile "$direct_proof"
    printf '%s  %s\n' "$(cat "$driver/closed-direct-types-proof.sha256")" "$direct_proof" | shasum -a 256 -c
  fi
fi

if [[ "$flat_test_record" == 1 ]]; then
  flat_test_proof="$frozen/flat-test-coverage.js"
  bun build "$source_dir/driver/flat-test-coverage-entry.ts" \
    --target=node --format=esm --external 'node:*' --external 'bun:*' --external typescript --minify-whitespace --outfile "$flat_test_proof"
  printf '%s  %s\n' "$(cat "$driver/flat-test-coverage.sha256")" "$flat_test_proof" | shasum -a 256 -c
fi
if [[ "$flat_record" == 1 ]]; then
  flat_proof="$frozen/flat-claims-proof.js"
  bun build "$source_dir/driver/flat-claims-proof-entry.ts" --target=node --format=esm \
    --external 'node:*' --external typescript --minify-whitespace --outfile "$flat_proof"
  printf '%s  %s\n' "$(cat "$driver/flat-claims-proof.sha256")" "$flat_proof" | shasum -a 256 -c
fi

archive="librusty_v8_release_$target.a.gz"
binding="src_binding_release_$target.rs"
release=https://github.com/denoland/rusty_v8/releases/download/v158.0.0
icu_commit=2a51536dfb3b448bdf3dae70c782ea2879c90904
download=(curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https'
  --connect-timeout 15 --max-time 120 --retry 2 --retry-max-time 120)
"${download[@]}" --max-filesize "$archive_bytes" --output "$work/$archive" "$release/$archive"
"${download[@]}" --max-filesize 40250 --output "$work/$binding" "$release/$binding"
"${download[@]}" --max-filesize 15000000 --output "$work/icu.b64" \
  "https://chromium.googlesource.com/chromium/deps/icu/+/$icu_commit/common/icudtl.dat?format=TEXT"
base64 -D -i "$work/icu.b64" -o "$driver/icu78.dat"
[[ "$(stat -f %z "$work/$archive")" == "$archive_bytes" && "$(stat -f %z "$work/$binding")" == 40250 && "$(stat -f %z "$driver/icu78.dat")" == 10824576 ]]
shasum -a 256 -c <<PINS
$archive_sha  $work/$archive
07e8fec5079dd66884d089ee6b93b6348080267b822ab52b9f7b19fedff32dd7  $work/$binding
e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2  $driver/icu78.dat
PINS

target_dir="$work/witness-target"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
cargo fetch --locked --target "$target" --manifest-path "$driver/Cargo.toml"
cargo fetch --locked --target "$target" --manifest-path "$producer/Cargo.toml"
RUSTY_V8_ARCHIVE="$work/$archive" RUSTY_V8_SRC_BINDING_PATH="$work/$binding" \
  cargo build --offline --locked --target "$target" --manifest-path "$driver/Cargo.toml" --target-dir "$driver/target" --bin overlay
binary="$work/v8-overlay"
mv "$driver/target/$target/debug/overlay" "$binary"
cargo clean --manifest-path "$driver/Cargo.toml" --target-dir "$driver/target"
test "$(lipo "$binary" -archs)" = "$machine"
unstripped_bytes="$(stat -f %z "$binary")"
if [[ "$machine" == arm64 || "$intel_stripped" == 1 ]]; then
  strip -S -x "$binary"
fi
codesign --force --sign - "$binary"
printf '%s\n' "$target" > "$evidence/target.txt"
codesign --verify --strict "$binary"
worker_bytes="$(stat -f %z "$binary")"
printf 'beforeStripBytes=%s\nworkerBytes=%s\n' "$unstripped_bytes" "$worker_bytes" > "$evidence/worker-bytes.txt"
if [[ "$intel_stripped" == 1 ]]; then
  cat "$evidence/worker-bytes.txt"
fi
if [[ "$machine" == arm64 || "$intel_stripped" == 1 ]]; then
  test "$worker_bytes" -le 67108864
fi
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
  sort_source=""
  if [[ "$profile" == sort ]]; then
    sort_source="${SEMCTX_DARWIN_V8_SORT_CHECKOUT:-}"
  fi
  bash "$source_dir/prepare-dependency-free-overlay.sh" "$checkout" "$fixture" "$profile" "$sort_source"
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
if [[ "$intel_stripped" == 1 ]]; then
  [[ "$(git -C "$checkout" --no-replace-objects rev-parse --verify HEAD)" == "$intel_source_head" ]]
  {
    printf 'sourceHead=%s\nsourceTree=%s\n' "$intel_source_head" "$intel_source_tree"
    printf 'nativeTarget=%s\nrunnerArch=%s\ntranslation=%s\n' "$target" "$RUNNER_ARCH" "${translated:-unavailable}"
    printf 'beforeStripBytes=%s\nworkerBytes=%s\n' "$unstripped_bytes" "$worker_bytes"
    printf 'workerSha256=%s\nworkerCdHash=%s\n' "$binary_sha" "$signed_cdhash"
  } | tee "$evidence/intel-stripped-worker.txt"
fi
if [[ -n "$product_prebuild" ]]; then
  bun "$checkout/scripts/native-darwin-v8-product.ts" --prepare \
    "$checkout" "$binary" "$frozen" "$product_prebuild" "$(git -C "$checkout" rev-parse --verify HEAD)" \
    "$worker_bytes" "$binary_sha" "$signed_cdhash" > "$evidence/product-v8-prebuild.sha256"
  exit 0
fi
if [[ "$machine" == arm64 || "$closed_auto" == 1 ]]; then
  worker_size="$(stat -f %z "$binary")"
  cli_profile=dev
  cli_profile_dir=debug
  if [[ "$flat_test_ordinary" == 1 ]]; then
    cli_profile=release
    cli_profile_dir=release
  fi
  cli_feature=typescript-v8-darwin-closed-claimless-record-preview
  if [[ "$closed_auto" == 1 ]]; then
    cli_feature=typescript-v8-darwin-closed-ordinary-record-preview
  fi
  if [[ "$flat_record" == 1 ]]; then
    cli_feature="$cli_feature,typescript-v8-darwin-flat-record-preview"
  fi
  if [[ "$flat_test_record" == 1 ]]; then
    cli_feature="$cli_feature,typescript-v8-darwin-flat-test-record-preview,legacy-typescript-ordinary-record-preview"
  fi
  if [[ "$flat_test_ordinary" == 1 ]]; then
    cli_feature="$cli_feature,typescript-v8-darwin-flat-test-ordinary-record-preview,typescript-v8-darwin-flat-test-repeat-preview"
  fi
  cargo fetch --locked --target "$target" --manifest-path "$checkout/rust/app/Cargo.toml"
  SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
    SEMCTX_PRIVATE_V8_WORKER_SHA256="$binary_sha" \
    SEMCTX_PRIVATE_V8_WORKER_LENGTH="$worker_size" \
    SEMCTX_PRIVATE_V8_WORKER_CDHASH="$signed_cdhash" \
    cargo build --offline --locked --target "$target" --manifest-path "$checkout/rust/app/Cargo.toml" \
      --target-dir "$target_dir" --features "$cli_feature" --bin semctx --profile "$cli_profile"
fi
if [[ "${SEMCTX_DARWIN_TS_INSTALLED_ZOD_RECORD:-0}" == 1 ]]; then
  test "$machine" = arm64
  test "${SEMCTX_DARWIN_TS_INSTALLED_ZOD_WITNESS:-0}" = 1
fi
dependency_archive="$work/zod-4.6.7.tgz"
"${download[@]}" --max-filesize 2097152 --output "$dependency_archive" \
  https://registry.npmjs.org/zod/-/zod-4.6.7.tgz
(
  if [[ "$machine" == arm64 && "${SEMCTX_DARWIN_TS_INSTALLED_ZOD_WITNESS:-0}" == 1 ]]; then
    SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
      cargo build --offline --locked --manifest-path "$producer/Cargo.toml" --target-dir "$target_dir" \
        --features macos-closed-v8-worker --example darwin-installed-zod-witness
    export SEMCTX_ZOD_DARWIN_WITNESS="$target_dir/debug/examples/darwin-installed-zod-witness"
    export SEMCTX_ZOD_DARWIN_CDHASH="$signed_cdhash"
    if [[ "${SEMCTX_DARWIN_TS_INSTALLED_ZOD_RECORD:-0}" == 1 ]]; then
      export SEMCTX_ZOD_DARWIN_RECORD_CLI="$target_dir/$target/$cli_profile_dir/semctx"
    fi
  fi
  python3 -B "$source_dir/zod-dependency-diagnostic.py" "$checkout" "$work/zod-validation-error" "$frozen" \
    "$binary" "$target_dir/debug/examples/macos-retained-v8-launcher" "$evidence" "$dependency_archive" "$binary_sha"
)


if [[ "$machine" == arm64 || "$closed_auto" == 1 ]]; then
  bundle="$work/private-closed-claimless-package"
  cli_evidence="$evidence/hello-record-cli"
  mkdir -p "$bundle/libexec/v8-inputs" "$cli_evidence"
  cp -p "$target_dir/$target/$cli_profile_dir/semctx" "$bundle/semctx"
  cp -p "$binary" "$bundle/libexec/v8-overlay"
  for member in analyzer.js sdk.json typescript.js closed-claimless-proof.js; do
    cp -p "$frozen/$member" "$bundle/libexec/v8-inputs/$member"
  done
  staged_worker="$bundle/libexec/v8-overlay"
  codesign --verify --strict "$staged_worker"
  test "$(stat -f %z "$staged_worker")" = "$worker_size"
  test "$(shasum -a 256 "$staged_worker" | cut -d ' ' -f 1)" = "$binary_sha"
  test "$(codesign -d --verbose=4 "$staged_worker" 2>&1 | sed -n 's/^CDHash=//p')" = "$signed_cdhash"
  printf 'size=%s\nsha256=%s\ncdhash=%s\n' "$worker_size" "$binary_sha" "$signed_cdhash" > "$cli_evidence/signed-worker.txt"
  shasum -a 256 "$bundle/semctx" "$staged_worker" "$bundle/libexec/v8-inputs/"* > "$cli_evidence/package.sha256"
  python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$work/hello" "$hello" "$cli_evidence" \
    --closed-claimless --darwin-suspended
  shasum -a 256 -c "$cli_evidence/package.sha256"
  if [[ "${SEMCTX_DARWIN_TS_CLOSED_DIRECT_TYPES_RECORD:-0}" == 1 || "$closed_auto" == 1 ]]; then
    (
      direct_member="$bundle/libexec/v8-inputs/closed-direct-types-proof.js"
      ln -- "$direct_proof" "$direct_member"
      trap 'rm -- "$direct_member"' EXIT
      if [[ "${SEMCTX_DARWIN_TS_CLOSED_DIRECT_TYPES_RECORD:-0}" == 1 ]]; then
        direct_evidence="$evidence/sort-direct-types-record-cli"
        mkdir -- "$direct_evidence"
        shasum -a 256 "$bundle/semctx" "$staged_worker" "$bundle/libexec/v8-inputs/"* > "$direct_evidence/package.sha256"
        python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$work/sort" "$evidence/sort" "$direct_evidence" \
          --closed-direct-types --darwin-suspended
        shasum -a 256 -c "$direct_evidence/package.sha256"
      fi
      if [[ "$closed_auto" == 1 ]]; then
        auto_bundle="$bundle"
        auto_isolation=(/usr/bin/env)
        if [[ "$closed_auto_npm" == 1 ]]; then
          auto_isolation=(/usr/bin/sandbox-exec -p '(version 1) (allow default) (deny network*)')
          npm_work=$(mktemp -d "$work/npm-v8-darwin.XXXXXX")
          stage="$npm_work/package"
          consumer="$npm_work/consumer"
          mkdir "$consumer"
          export npm_config_cache="$npm_work/cache" npm_config_update_notifier=false
          version=$(node -p 'require(process.argv[1]).version' "$checkout/apps/cli/package.json")
          source_head=$(git -C "$checkout" rev-parse --verify HEAD)
          npm_input="$evidence/darwin-npm-input.json"
          replay=("${auto_isolation[@]}" python3 -I "$checkout/scripts/stage-native-v8-npm-replay.py")
          "${replay[@]}" measure-darwin-closed "$bundle" "$npm_input" "$source_head" "$worker_size" "$binary_sha" "$signed_cdhash"
          "${replay[@]}" stage-darwin-closed "$bundle" "$npm_input" "$source_head" "$checkout/LICENSE" "$version" "$stage"
          "${auto_isolation[@]}" npm pack --offline --ignore-scripts --json --pack-destination "$consumer" "$stage" > "$consumer/npm-pack.json"
          "${auto_isolation[@]}" bun "$checkout/scripts/prepare-preview-consumer.ts" legacy-typescript-v8-record "$stage" "$consumer"
          (cd "$consumer" && "${auto_isolation[@]}" npm ci --offline --ignore-scripts --no-audit --no-fund)
          auto_bundle="$consumer/node_modules/semctx-private-legacy-typescript-v8-record"
          verify_installed=("${replay[@]}" verify-installed-darwin-closed "$stage" "$npm_input" "$source_head" "$checkout/LICENSE" "$version" "$auto_bundle")
          "${verify_installed[@]}"
          shasum -a 256 "$consumer/"*.tgz "$consumer/package-lock.json" "$npm_input" > "$evidence/darwin-npm.sha256"
        fi
        for profile in hello sort; do
          proof=claimless
          [[ "$profile" != sort ]] || proof=direct-types
          auto_args=(--closed-auto "$proof" --darwin-suspended)
          if [[ "$profile" == sort && ",$cli_feature," == *,legacy-typescript-ordinary-record-preview,* ]]; then
            auto_args+=(--quickjs-precedence)
          fi
          if [[ "$closed_auto_npm" == 1 ]]; then
            auto_args+=(--installed-cli-alias "$consumer/node_modules/.bin/semctx")
          fi
          auto_evidence="$evidence/$profile-auto-record-cli"
          mkdir -- "$auto_evidence"
          shasum -a 256 "$auto_bundle/semctx" "$auto_bundle/libexec/v8-overlay" "$auto_bundle/libexec/v8-inputs/"* > "$auto_evidence/package.sha256"
          "${auto_isolation[@]}" python3 -B "$source_dir/record-cli-witness.py" "$auto_bundle" "$work/$profile" "$evidence/$profile" "$auto_evidence" \
            "${auto_args[@]}"
          shasum -a 256 -c "$auto_evidence/package.sha256"
        done
        if [[ "$closed_auto_npm" == 1 ]]; then
          "${verify_installed[@]}"
          shasum -a 256 -c "$evidence/darwin-npm.sha256"
        fi
      fi
    )
    shasum -a 256 -c "$cli_evidence/package.sha256"
  fi
  if [[ "$flat_record" == 1 ]]; then
    (
      flat_fixture="$work/sort"
      flat_archive="$work/typescript-3.7.2.tgz"
      flat_reference="$evidence/sort-flat-stock"
      flat_evidence="$evidence/sort-flat-record-cli"
      mkdir -- "$flat_reference" "$flat_evidence"
      curl --fail --silent --show-error --proto '=https' --max-time 120 --max-filesize 9437184 \
        --output "$flat_archive" https://registry.npmjs.org/typescript/-/typescript-3.7.2.tgz
      python3 -B "$source_dir/materialize-sort-dependency.py" "$flat_fixture" "$flat_archive" \
        > "$flat_evidence/archive.json"
      python3 -B "$source_dir/dependency-free-overlay.py" "$checkout" "$frozen" "$binary" "$target_dir" \
        "$flat_fixture" "$flat_reference" "$target_dir/debug/examples/macos-retained-v8-launcher" "$binary_sha" sort-installed-stock
      flat_member="$bundle/libexec/v8-inputs/flat-claims-proof.js"
      ln -- "$flat_proof" "$flat_member"
      trap 'rm -- "$flat_member"' EXIT
      shasum -a 256 "$bundle/semctx" "$staged_worker" "$bundle/libexec/v8-inputs/"* > "$flat_evidence/package.sha256"
      python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$flat_fixture" "$flat_reference" "$flat_evidence" \
        --flat-dependency --flat-ordinary --darwin-suspended
      shasum -a 256 -c "$flat_evidence/package.sha256"
    )
    shasum -a 256 -c "$cli_evidence/package.sha256"
  fi
fi
if [[ "$machine" == arm64 && "${SEMCTX_DARWIN_TS_FLAT_DEPENDENCY_WITNESS:-0}" == 1 ]]; then
  flat_fixture="$work/flat-ts-extras"
  flat_vendor="$work/flat-vendor"
  flat_head=3ad702542b620506aef816470dda55973d222e3d
  mkdir "$flat_vendor"
  cp "$producer/tests/native-v8-windows/"{overlay.py,vendor-archives.json} "$flat_vendor/"
  python3 -B "$flat_vendor/overlay.py" --acquire
  git -c maintenance.auto=false init -q --template= "$flat_fixture"
  git -C "$flat_fixture" -c maintenance.auto=false -c transfer.fsckObjects=true fetch --depth=1 --no-tags \
    https://github.com/sindresorhus/ts-extras.git "$flat_head"
  git -C "$flat_fixture" -c maintenance.auto=false -c core.autocrlf=false checkout --detach --quiet FETCH_HEAD
  test "$(git -C "$flat_fixture" rev-parse --verify HEAD)" = "$flat_head"
  mkdir -p -- "$flat_fixture/.git/info" "$flat_fixture/.semctx"
  cp -- "$checkout/packages/core/src/config-defaults-v1.json" "$flat_fixture/.semctx/config.json"
  printf '\n.semctx/\n' >> "$flat_fixture/.git/info/exclude"
  python3 -B "$flat_vendor/overlay.py" --materialize "$flat_fixture"
  SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
    cargo build --offline --locked --manifest-path "$producer/Cargo.toml" --target-dir "$target_dir" \
      --features macos-closed-v8-worker --example retained-flat-dependencies
  python3 -B "$source_dir/flat-dependency-witness.py" "$checkout" "$flat_fixture" "$frozen" "$binary" \
    "$target_dir/debug/examples/retained-flat-dependencies" "$flat_vendor/inventory.json" "$evidence"
  if [[ "$flat_test_record" == 1 ]]; then
    (
      proof_member="$bundle/libexec/v8-inputs/flat-test-coverage.js"
      ln -- "$flat_test_proof" "$proof_member"
      trap 'rm -- "$proof_member"' EXIT
      for test_profile in plain inherited; do
        test_stem=flat-tests
        test_flags=(--flat-dependency --flat-test-coverage --darwin-suspended)
        if [[ "$test_profile" == inherited ]]; then
          test_stem=flat-tests-inherited
          test_flags+=(--flat-test-inherited)
        fi
        test_root="$work/$test_stem"
        test_reference="$evidence/$test_stem-stock"
        test_evidence="$evidence/$test_stem-record-cli"
        mkdir -- "$test_reference" "$test_evidence"
        bash "$source_dir/prepare-flat-test-coverage-record.sh" \
          "$checkout" "$flat_fixture" "$test_root" "$test_reference" "$test_profile"
        shasum -a 256 "$bundle/semctx" "$staged_worker" "$bundle/libexec/v8-inputs/"* > "$test_evidence/package.sha256"
        python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$test_root" "$test_reference" "$test_evidence" \
          "${test_flags[@]}"
        shasum -a 256 -c "$test_evidence/package.sha256"
      done
      phase_test_log="$evidence/flat-test-reader-build.jsonl"
      SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
        SEMCTX_PRIVATE_V8_WORKER_SHA256="$binary_sha" \
        SEMCTX_PRIVATE_V8_WORKER_LENGTH="$worker_size" \
        SEMCTX_PRIVATE_V8_WORKER_CDHASH="$signed_cdhash" \
        cargo test --offline --locked --target "$target" --manifest-path "$checkout/rust/app/Cargo.toml" \
          --target-dir "$target_dir" --features "$cli_feature" --bin semctx --no-run --message-format json > "$phase_test_log"
      phase_test_executable=$(python3 -B - "$phase_test_log" <<'PYTHON'
import json
import sys

with open(sys.argv[1]) as log:
    artifacts = [message["executable"] for message in map(json.loads, log)
                 if message["reason"] == "compiler-artifact" and message["target"]["name"] == "semctx"
                 and message["profile"]["test"] and message["executable"]]
assert len(artifacts) == 1
print(artifacts[0])
PYTHON
      )
      phase_test="$bundle/semctx-reader-phase-test"
      cp -- "$phase_test_executable" "$phase_test"
      full_reference="$evidence/flat-ts-extras-stock"
      full_evidence="$evidence/flat-ts-extras-record-cli"
      mkdir -- "$full_reference" "$full_evidence"
      test -z "$(git -C "$flat_fixture" status --porcelain --untracked-files=all)"
      printf '%s\n' 'Recording the Bun reference for the complete ts-extras workspace'
      (
        cd -- "$flat_fixture"
        test "$(bun --version)" = 1.4.3
        BUN_RUNTIME_TRANSPILER_CACHE_PATH=0 bun --no-install "$checkout/apps/cli/src/index.ts" \
          index --record --json --workers 1 > "$full_reference/stock-index.stdout" 2> "$full_reference/stock-index.stderr"
      )
      printf '0\n' > "$full_reference/stock-index.exit"
      printf '{"fixtureHead":"%s"}\n' "$flat_head" > "$full_reference/receipt.json"
      mv -- "$flat_fixture/.semctx/semctx.db" "$full_reference/stock.db"
      mv -- "$flat_fixture/.semctx/verification-state.json" "$full_reference/stock-v3.json"
      shasum -a 256 "$bundle/semctx" "$staged_worker" "$bundle/libexec/v8-inputs/"* > "$full_evidence/package.sha256"
      full_flags=(--flat-dependency --flat-test-coverage --flat-test-ts-extras --darwin-suspended --recorded-reader-phase-test "$phase_test")
      if [[ "$flat_test_ordinary" == 1 ]]; then
        full_flags+=(--flat-test-ordinary --flat-test-repeat)
      fi
      printf '%s\n' 'Comparing the complete ts-extras index, recorded reads and refusals'
      python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$flat_fixture" "$full_reference" "$full_evidence" \
        "${full_flags[@]}"
      shasum -a 256 -c "$full_evidence/package.sha256"
    )
  fi
fi
