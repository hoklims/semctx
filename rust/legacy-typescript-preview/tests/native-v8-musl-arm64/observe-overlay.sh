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
case "${SEMCTX_MUSL_PLATFORM:-linux/arm64}" in
  linux/arm64) platform=linux/arm64; target=aarch64-unknown-linux-musl; node_arch=arm64; elf_machine=AArch64 ;;
  linux/amd64) platform=linux/amd64; target=x86_64-unknown-linux-musl; node_arch=x64; elf_machine='Advanced Micro Devices X86-64' ;;
  *) exit 1 ;;
esac
closed_claimless="${SEMCTX_MUSL_TS_CLOSED_CLAIMLESS_RECORD:-0}"
if [[ "$closed_claimless" == 1 ]]; then
  [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 && "${SEMCTX_MUSL_TS_RECORD_CLI:-0}" == 1 ]]
fi
closed_direct_types="${SEMCTX_MUSL_TS_CLOSED_DIRECT_TYPES_RECORD:-0}"
if [[ "$closed_direct_types" == 1 ]]; then
  [[ "$closed_claimless" == 1 ]]
fi
installed_zod_archive="${SEMCTX_MUSL_TS_INSTALLED_ZOD_ARCHIVE:-}"
if [[ -n "$installed_zod_archive" ]]; then
  [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 && -f "$installed_zod_archive" ]]
fi
product_prebuild="${SEMCTX_GNU217_X64_V8_PREBUILD:-}"
product_test="${SEMCTX_GNU217_X64_V8_TEST_WORKSPACE:-0}"
product_ordinary="${SEMCTX_GNU217_X64_V8_TEST_ORDINARY:-0}"
[[ "$product_ordinary" == 0 || ( "$product_ordinary" == 1 && "$product_test" == 1 ) ]]
x64_flat_record="${SEMCTX_MUSL_TS_X64_FLAT_RECORD:-0}"
if [[ "$x64_flat_record" == 1 ]]; then
  [[ "$platform" == linux/amd64 && "${SEMCTX_MUSL_TS_X64_MEMFD_WITNESS:-0}" == 1 ]]
fi
x64_test_coverage="${SEMCTX_MUSL_TS_X64_TEST_COVERAGE:-0}"
if [[ "$x64_test_coverage" == 1 ]]; then
  [[ "$platform" == linux/amd64 && "${SEMCTX_MUSL_TS_X64_MEMFD_WITNESS:-0}" == 1 ]]
fi
if [[ "$product_test" == 1 ]]; then
  [[ -n "$product_prebuild" && "$x64_test_coverage" == 1 && "$x64_flat_record" == 1 ]]
fi
x64_flat_test_record="${SEMCTX_MUSL_TS_X64_FLAT_TEST_RECORD:-0}"
if [[ "$x64_flat_test_record" == 1 ]]; then
  [[ "$x64_test_coverage" == 1 && -z "${SEMCTX_GNU217_X64_V8_PREBUILD:-}" ]]
fi
x64_flat_test_read="${SEMCTX_MUSL_TS_X64_FLAT_TEST_READ:-0}"
if [[ "$x64_flat_test_read" == 1 ]]; then
  [[ "$x64_flat_test_record" == 1 ]]
fi
arm64_test_protocol="${SEMCTX_MUSL_TS_ARM64_FLAT_TEST_PROTOCOL:-0}"
arm64_test_prebuild="${SEMCTX_MUSL_TS_ARM64_FLAT_TEST_PREBUILD:-0}"
arm64_ordinary_prebuild="${SEMCTX_MUSL_TS_ARM64_FLAT_TEST_ORDINARY:-0}"
[[ "$arm64_ordinary_prebuild" == 0 || ( "$arm64_ordinary_prebuild" == 1 && "$arm64_test_prebuild" == 1 ) ]]
if [[ "$arm64_test_prebuild" == 1 ]]; then
  [[ "$arm64_test_protocol" == 1 && "${SEMCTX_MUSL_TS_PREBUILD_ONLY:-0}" == 1 ]]
fi
arm64_rust_test="${SEMCTX_MUSL_TS_ARM64_RUST_FLAT_TEST:-0}"
if [[ "$arm64_rust_test" == 1 ]]; then
  test "$arm64_test_protocol" = 1
fi
if [[ "$arm64_test_protocol" == 1 ]]; then
  [[ "$platform" == linux/arm64 && "${SEMCTX_MUSL_TS_RECORD_SHADOW:-0}" == 1 ]]
fi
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
if [[ "$closed_claimless" == 1 ]]; then
  closed_proof="$frozen/closed-claimless-proof.js"
  bun build "$source_dir/driver/closed-claimless-proof-entry.ts" \
    --target=node --format=esm --external 'node:*' --external typescript --minify-whitespace --outfile "$closed_proof"
  printf '%s  %s\n' "$(cat "$source_dir/driver/closed-claimless-proof.sha256")" "$closed_proof" | sha256sum --check
fi
if [[ "$closed_direct_types" == 1 ]]; then
  direct_proof="$frozen/closed-direct-types-proof.js"
  bun build "$source_dir/driver/closed-direct-types-proof-entry.ts" \
    --target=node --format=esm --external 'node:*' --external typescript --minify-whitespace --outfile "$direct_proof"
  printf '%s  %s\n' "$(cat "$source_dir/driver/closed-direct-types-proof.sha256")" "$direct_proof" | sha256sum --check
fi
if [[ -n "$installed_zod_archive" ]]; then
  installed_zod_proof="$frozen/installed-zod-claim-proof.js"
  bun build "$source_dir/driver/installed-zod-claim-entry.ts" \
    --target=node --format=esm --external 'node:*' --external typescript --minify-whitespace --outfile "$installed_zod_proof"
  printf '%s  %s\n' "$(cat "$source_dir/driver/installed-zod-claim-proof.sha256")" "$installed_zod_proof" | sha256sum --check
fi
if [[ "$x64_test_coverage" == 1 || "$arm64_test_protocol" == 1 ]]; then
  coverage_proof="$frozen/flat-test-coverage.js"
  bun build "$source_dir/driver/flat-test-coverage-entry.ts" \
    --target=node --format=esm --external 'node:*' --external 'bun:*' --external typescript --minify-whitespace --outfile "$coverage_proof"
  printf '%s  %s\n' "$(cat "$source_dir/driver/flat-test-coverage.sha256")" "$coverage_proof" | sha256sum --check
fi
if [[ "$x64_flat_record" == 1 ]]; then
  flat_proof="$frozen/flat-claims-proof.js"
  bun build "$source_dir/driver/flat-claims-proof-entry.ts" \
    --target=node --format=esm --external 'node:*' --external typescript --minify-whitespace --outfile "$flat_proof"
  printf '%s  %s\n' "$(cat "$source_dir/driver/flat-claims-proof.sha256")" "$flat_proof" | sha256sum --check
fi
compiler="$(bun -e 'console.log(Bun.resolveSync("typescript", process.argv.at(-1)))' "$checkout/packages/ts-analyzer/src")"
cp -- "$producer/producer-inputs" "$work/driver/producer-inputs"
python3 "$source_dir/prepare-posix-overlay.py" "$producer/tests/native-v8-windows" "$probe" "$node_arch"
python3 "$probe/prepare-host-assets.py" "$producer" "$assets"
python3 "$probe/overlay.py" --acquire
git -c maintenance.auto=false init -q --template= "$fixture"
git -C "$fixture" -c maintenance.auto=false -c transfer.fsckObjects=true fetch --depth=1 --no-tags https://github.com/sindresorhus/ts-extras.git "$head"
git -C "$fixture" -c maintenance.auto=false -c core.autocrlf=false checkout --detach --quiet FETCH_HEAD
test "$(git -C "$fixture" rev-parse --verify HEAD)" = "$head"
mkdir -p -- "$fixture/.git/info" "$fixture/.semctx"
cp -- "$checkout/packages/core/src/config-defaults-v1.json" "$fixture/.semctx/config.json"
printf '\n.semctx/\n' >> "$fixture/.git/info/exclude"

docker run --rm --pull=never --platform "$platform" --network=none --read-only --tmpfs /tmp \
  --mount "type=bind,src=$work,dst=/work" --workdir /work/driver -e CARGO_HOME=/work/cache \
  -e "SEMCTX_MUSL_TARGET=$target" -e "RUSTY_V8_ARCHIVE=/work/$archive_name" -e "RUSTY_V8_SRC_BINDING_PATH=/work/$bindings_name" \
  -e 'RUSTFLAGS=-C target-feature=+crt-static' "$builder" sh -ec '
  target="$SEMCTX_MUSL_TARGET"
  compiler_runtime=$(realpath "$(cc -print-libgcc-file-name)")
  rust_libdir=$(rustc --print target-libdir --target "$target")
  {
    printf "target=%s\n" "$target"
    rustc -vV
    cargo -V
    cc -dumpfullversion
    printf "compiler=%s\n" "$(realpath "$(command -v cc)")"
    printf "configuredLinker=%s\n" "$(cc -print-prog-name=ld)"
    apk --version
    apk list --installed musl musl-dev gcc libgcc
    apk info --who-owns "$compiler_runtime" || printf "compilerRuntimeOwner=unresolved\n"
    printf "rustTargetLibdir=%s\ncompilerRuntime=%s\n" "$rust_libdir" "$compiler_runtime"
  } > /work/overlay-link-toolchain.txt
  cargo tree --locked --offline --target "$target" --edges normal --prefix none > /tmp/overlay-cargo-runtime
  LC_ALL=C sort -u /tmp/overlay-cargo-runtime > /work/overlay-link-cargo-runtime.txt
  cargo rustc --locked --offline --release --target "$target" --bin overlay -- \
    -C "link-arg=$compiler_runtime" -C "link-arg=-Wl,-Map=/tmp/overlay-link.map"
  test -s /tmp/overlay-link.map
  : > /work/overlay-link-selected-members.txt
  if LC_ALL=C awk '\''
    /^Archive member included to satisfy reference by file/ { selected = 1; next }
    selected && NF && $0 !~ /^[[:space:]]/ {
      if ($1 ~ /\.(a|rlib)\([^()]+\)$/) {
        member = $1
        print member > "/work/overlay-link-selected-members.txt"
        sub(/\(.*/, "", member)
        print member
        seen = 1
      } else {
        selected = 0
      }
    }
    END { if (!seen) exit 1 }
  '\'' /tmp/overlay-link.map > /tmp/overlay-selected-archives; then
    printf "selectedArchives=gnu-map\n" >> /work/overlay-link-toolchain.txt
  else
    : > /tmp/overlay-selected-archives
    printf "selectedArchives=unrecognized-map\n" >> /work/overlay-link-toolchain.txt
  fi
  awk '\''$1 == "LOAD" && $2 ~ /\.(o|a|rlib)$/ { print $2 }'\'' /tmp/overlay-link.map > /tmp/overlay-load-paths
  for inventory in selected-archives load-paths; do
    LC_ALL=C sort -u "/tmp/overlay-$inventory" > /tmp/overlay-paths
    : > "/work/overlay-link-$inventory.sha256"
    : > "/work/overlay-link-$inventory-unretained.txt"
    while IFS= read -r path; do
      if test -f "$path"; then
        sha256sum "$(realpath "$path")" >> "/work/overlay-link-$inventory.sha256"
      else
        printf "%s\n" "$path" >> "/work/overlay-link-$inventory-unretained.txt"
      fi
    done < /tmp/overlay-paths
  done
  sha256sum "$compiler_runtime" > /work/overlay-link-compiler-runtime.sha256
  cp "target/$target/release/overlay" /work/payload/v8-overlay
'
for name in toolchain.txt cargo-runtime.txt compiler-runtime.sha256 \
  selected-members.txt selected-archives.sha256 selected-archives-unretained.txt \
  load-paths.sha256 load-paths-unretained.txt; do
  mv -- "$work/overlay-link-$name" "$overlay_evidence/link-$name"
done
built="$work/payload/v8-overlay"
mkdir -p -- "$work/package-stage/libexec"
staged_worker="$work/package-stage/libexec/v8-overlay"
strip --strip-unneeded -o "$staged_worker" "$built"
chmod 0555 -- "$staged_worker"
worker_size="$(stat -c %s "$staged_worker")"
printf 'workerBytes=%s\n' "$worker_size" > "$overlay_evidence/worker-bytes.txt"
binary_sha="$(sha256sum "$staged_worker" | cut -d ' ' -f 1)"
mv -- "$work/package-stage" "$work/private-worker-package"
binary="$work/private-worker-package/libexec/v8-overlay"
printf '%s  %s\n' "$binary_sha" "$binary" | sha256sum --check
readelf -h -l -d -V "$binary" > "$overlay_evidence/elf.txt"
grep -Eq "Machine:[[:space:]]+${elf_machine}$" "$overlay_evidence/elf.txt"
if grep -Eq '(^[[:space:]]+INTERP|\(NEEDED\)|GLIBC_)' "$overlay_evidence/elf.txt"; then
  echo 'Unexpected dynamic loader dependency' >&2
  exit 1
fi
sha256sum "$binary" "$frozen/"* "$assets/"* "$probe/inventory.json" > "$overlay_evidence/inputs.sha256"
python3 -I - "$overlay_evidence" "$binary" "$worker_size" "$binary_sha" "$target" "$builder" \
  "$(git -C "$checkout" rev-parse --verify HEAD)" "$(git -C "$checkout" rev-parse --verify 'HEAD^{tree}')" \
  "$work/driver/Cargo.lock" "$work/$archive_name" "$work/$bindings_name" "$work/driver/icu78.dat" <<'PY_LINK_RECEIPT'
import hashlib
import json
from pathlib import Path
import sys

(evidence, worker, worker_size, worker_sha, target, builder, source_head, source_tree,
 driver_lock, v8_archive, v8_binding, icu_data) = sys.argv[1:]
evidence = Path(evidence)


def measure(path):
    digest = hashlib.sha256()
    size = 0
    with Path(path).open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
            size += len(chunk)
    return {"sha256": digest.hexdigest(), "size": size}


def lines(path):
    return Path(path).read_text(encoding="utf-8").splitlines()


def observe_paths(digests, unretained):
    return {
        "retained": measure(evidence / digests),
        "unretained": measure(evidence / unretained),
        "unretainedCount": len(lines(evidence / unretained)),
    }


worker_measurement = measure(worker)
if worker_measurement != {"sha256": worker_sha, "size": int(worker_size)}:
    raise ValueError("Linux V8 worker changed before link receipt")
toolchain = evidence / "link-toolchain.txt"
modes = [line.partition("=")[2] for line in lines(toolchain) if line.startswith("selectedArchives=")]
selected_members = evidence / "link-selected-members.txt"
if modes not in (["gnu-map"], ["unrecognized-map"]):
    raise ValueError("Unexpected Linux V8 selected archive evidence mode")
selected_count = len(lines(selected_members))
if (selected_count > 0) != (modes == ["gnu-map"]):
    raise ValueError("Linux V8 selected archive evidence disagrees with map mode")
receipt = {
    "schemaVersion": 1,
    "scope": "worker-link-input-observation",
    "source": {"head": source_head, "tree": source_tree},
    "target": target,
    "builderImage": builder,
    "worker": worker_measurement,
    "inputs": {
        "driverCargoLock": measure(driver_lock),
        "rustyV8Archive": measure(v8_archive),
        "rustyV8Binding": measure(v8_binding),
        "icuData": measure(icu_data),
        "overlayInputs": measure(evidence / "inputs.sha256"),
    },
    "link": {
        "toolchain": measure(toolchain),
        "cargoRuntime": measure(evidence / "link-cargo-runtime.txt"),
        "compilerRuntime": measure(evidence / "link-compiler-runtime.sha256"),
        "selected": {
            "mode": modes[0],
            "members": measure(selected_members),
            "memberCount": selected_count if modes == ["gnu-map"] else None,
            **observe_paths("link-selected-archives.sha256", "link-selected-archives-unretained.txt"),
        },
        "loaded": observe_paths("link-load-paths.sha256", "link-load-paths-unretained.txt"),
    },
}
with (evidence / "link-receipt.json").open("x", encoding="utf-8", newline="\n") as output:
    output.write(json.dumps(receipt, sort_keys=True, separators=(",", ":")) + "\n")
PY_LINK_RECEIPT
if [[ "$platform" == linux/amd64 ]]; then
  test "$worker_size" -le 67108864
  SEMCTX_MUSL_TS_PUBLICATION_DTO=1 SEMCTX_MUSL_TS_HELD_CAPTURE=0 SEMCTX_MUSL_TS_PHYSICAL_CAPTURE=0 \
    python3 -B "$source_dir/run-overlay.py" \
    "$checkout" "$frozen" "$fixture" "$compiler" "$probe" "$binary" "$overlay_evidence" "$old_userspace" "$binary_sha"
  if [[ "${SEMCTX_MUSL_TS_X64_MEMFD_WITNESS:-0}" == 1 ]]; then
    [[ "$(uname -m)" == x86_64 ]]
    host_target=x86_64-unknown-linux-gnu
    host_target_dir="$work/x64-memfd-target"
    witness_evidence="$evidence/x64-memfd"
    mkdir -- "$witness_evidence"
    {
      uname -smr
      getconf GNU_LIBC_VERSION
      rustc +1.95.0 -vV
    } > "$witness_evidence/host.txt"
    grep -Fx "host: $host_target" "$witness_evidence/host.txt"
    python3 -B "$probe/overlay.py" --materialize "$fixture"
    cargo +1.95.0 fetch --locked --target "$host_target" --manifest-path "$producer/Cargo.toml"
    SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
      cargo +1.95.0 build --offline --locked --target "$host_target" --manifest-path "$producer/Cargo.toml" \
        --target-dir "$host_target_dir" --features linux-x64-flat-v8-witness \
        --example linux-x64-retained-flat-dependencies -j 2
    observer="$host_target_dir/$host_target/debug/examples/linux-x64-retained-flat-dependencies"
    sha256sum "$observer" "$binary" "$probe/inventory.json" > "$witness_evidence/inputs.sha256"
    python3 -B "$source_dir/flat-dependency-witness.py" "$checkout" "$fixture" "$frozen" "$binary" \
      "$observer" "$probe/inventory.json" "$witness_evidence" "$binary_sha"
    if [[ "$x64_test_coverage" == 1 ]]; then
      coverage_evidence="$witness_evidence/test-coverage"
      mkdir -- "$coverage_evidence"
      python3 -B "$source_dir/flat-test-coverage-witness.py" "$binary" "$frozen" \
        "$witness_evidence/flat-dependency/native" "$coverage_evidence"
    fi
    sha256sum --check "$witness_evidence/inputs.sha256"
    app_features=
    if [[ "$x64_flat_test_record" == 1 ]]; then
      app_features=typescript-v8-linux-x64-flat-test-record-preview
      if [[ "$x64_flat_test_read" == 1 ]]; then
        app_features=typescript-v8-linux-x64-flat-test-read-preview
      fi
    elif [[ "$x64_flat_record" == 1 && -z "$product_prebuild" ]]; then
      app_features=typescript-v8-linux-x64-flat-record-preview
    fi
    if [[ -n "$app_features" ]]; then
      cargo +1.95.0 fetch --locked --target "$host_target" --manifest-path "$checkout/rust/app/Cargo.toml"
      SEMCTX_PRIVATE_V8_WORKER_SHA256="$binary_sha" SEMCTX_PRIVATE_V8_WORKER_LENGTH="$worker_size" \
        SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
        cargo +1.95.0 build --offline --locked --target "$host_target" --manifest-path "$checkout/rust/app/Cargo.toml" \
          --target-dir "$host_target_dir" --features "$app_features" --bin semctx -j 2
    fi
    if [[ "$x64_flat_record" == 1 ]]; then
      flat_record_evidence="$evidence/x64-flat-record"
      mkdir -- "$flat_record_evidence"
      flat_archive="$work/typescript-3.7.2.tgz"
      curl --fail --silent --show-error --proto '=https' --max-time 120 --max-filesize 9437184 \
        --output "$flat_archive" https://registry.npmjs.org/typescript/-/typescript-3.7.2.tgz
      bash "$source_dir/prepare-dependency-free-overlay.sh" "$checkout" "$work/sort" sort
      bash "$source_dir/prepare-dependency-free-overlay.sh" "$checkout" "$work/hello" hello
      if [[ -n "$product_prebuild" ]]; then
        bash "$source_dir/replay-linux-x64-flat-record.sh" "$checkout" "$work" "$flat_record_evidence" \
          "$frozen" "$binary" "$binary_sha" --reference-only "$flat_archive" "$work/sort" "$work/hello"
        product_coordinates=("$checkout" "$binary" "$worker_size" "$binary_sha" "$frozen"
          "$work/hello" "$work/sort" "$flat_record_evidence" "$product_prebuild" "$(git -C "$checkout" rev-parse --verify HEAD)")
        if [[ "$product_test" == 1 ]]; then
          mkdir -- "$flat_record_evidence/ts-extras-stock"
          python3 -B "$source_dir/dependency-free-overlay.py" "$checkout" "$frozen" "$binary" "$host_target_dir" \
            "$fixture" "$flat_record_evidence/ts-extras-stock" unused "$binary_sha" ts-extras-installed-stock
          product_coordinates+=("$fixture")
          if [[ "$product_ordinary" == 1 ]]; then
            product_coordinates+=(--ordinary-ts-extras)
          fi
        fi
        python3 -I "$checkout/scripts/prepare-gnu217-x64-v8-input.py" "${product_coordinates[@]}" \
          > "$flat_record_evidence/product-input.sha256"
      else
        bash "$source_dir/replay-linux-x64-flat-record.sh" "$checkout" "$work" "$flat_record_evidence" \
          "$frozen" "$binary" "$binary_sha" "$host_target_dir/$host_target/debug/semctx" \
          "$flat_archive" "$work/sort" "$work/hello"
      fi
    fi
    if [[ "$x64_flat_test_record" == 1 ]]; then
      test_bundle="$work/private-test-coverage-package"
      test_reference="$evidence/x64-flat-test-stock"
      test_evidence="$evidence/x64-flat-test-record"
      mkdir -p -- "$test_bundle/libexec/v8-inputs" "$test_reference" "$test_evidence"
      cp -- "$host_target_dir/$host_target/debug/semctx" "$test_bundle/semctx"
      cp -- "$binary" "$test_bundle/libexec/v8-overlay"
      cp -- "$frozen/"{analyzer.js,sdk.json,typescript.js,flat-test-coverage.js} "$test_bundle/libexec/v8-inputs"
      printf '%s  %s\n' "$binary_sha" "$test_bundle/libexec/v8-overlay" | sha256sum --check
      sha256sum "$test_bundle/semctx" "$test_bundle/libexec/v8-overlay" "$test_bundle/libexec/v8-inputs/"* > "$test_evidence/members.sha256"
      python3 -B "$source_dir/dependency-free-overlay.py" "$checkout" "$frozen" "$binary" "$host_target_dir" \
        "$fixture" "$test_reference" unused "$binary_sha" ts-extras-installed-stock
      test_flags=(--flat-dependency --flat-test-coverage --flat-test-ts-extras --linux-x64-flat-verdict direct-types)
      if [[ "$x64_flat_test_read" == 1 ]]; then
        test_flags+=(--recorded-linux-flat-reader)
      fi
      python3 -B "$source_dir/record-cli-witness.py" "$test_bundle" "$fixture" "$test_reference" "$test_evidence" \
        "${test_flags[@]}"
      sha256sum --check "$test_evidence/members.sha256"
    fi
    cargo +1.95.0 clean --manifest-path "$producer/Cargo.toml" --target-dir "$host_target_dir"
  fi
  exit 0
fi
SEMCTX_MUSL_TS_ARM64_FLAT_TEST_PROTOCOL=0 SEMCTX_MUSL_TS_PUBLICATION_DTO=0 python3 "$source_dir/run-overlay.py" \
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
arm64_rust_test_binary=
if [[ "$arm64_rust_test" == 1 ]]; then
  test "$(uname -m)" = aarch64
  SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
    cargo +1.95.0 build --offline --locked --manifest-path "$producer/Cargo.toml" --target-dir "$work/shadow-target" \
      --features linux-arm64-flat-v8-test-witness --example linux-arm64-retained-flat-test -j 2
  arm64_rust_test_binary="$work/shadow-target/debug/examples/linux-arm64-retained-flat-test"
fi
SEMCTX_MUSL_TS_PUBLICATION_DTO=1 SEMCTX_MUSL_TS_HELD_CAPTURE=1 SEMCTX_MUSL_TS_PHYSICAL_CAPTURE=1 \
  SEMCTX_MUSL_TS_ARM64_FLAT_TEST_PROTOCOL="$arm64_test_protocol" \
  SEMCTX_MUSL_TS_ARM64_RUST_FLAT_TEST_BINARY="$arm64_rust_test_binary" \
  SEMCTX_MUSL_TS_SQLITE_SHADOW="$work/shadow-target/debug/examples/typescript_overlay_shadow" \
  python3 -B "$source_dir/run-overlay.py" \
  "$checkout" "$frozen" "$fixture" "$compiler" "$probe" "$binary" "$publication_evidence" "$old_userspace" "$binary_sha"

if [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 ]]; then
  zod_fixture="$work/zod-validation-error"
  zod_evidence="$evidence/dependency-free-overlay"
  mkdir -- "$zod_evidence"
  bash "$source_dir/prepare-dependency-free-overlay.sh" "$checkout" "$zod_fixture"
  python3 -B "$source_dir/dependency-free-overlay.py" \
    "$checkout" "$frozen" "$binary" "$work/shadow-target" "$zod_fixture" "$zod_evidence" "$old_userspace" "$binary_sha"
  if [[ -n "$installed_zod_archive" ]]; then
    python3 -B "$source_dir/zod-dependency-diagnostic.py" --installed-claims-linux \
      "$checkout" "$zod_fixture" "$frozen" "$binary" "$old_userspace" "$zod_evidence" \
      "$installed_zod_archive" "$binary_sha"
  fi
fi

if [[ "${SEMCTX_MUSL_TS_RECORD_CLI:-0}" == 1 || "${SEMCTX_MUSL_TS_PREBUILD_ONLY:-0}" == 1 ]]; then
  [[ "${SEMCTX_MUSL_TS_DIRECT_SHADOW:-0}" == 1 && "${SEMCTX_MUSL_TS_RECORD_SHADOW:-0}" == 1 ]]
  test -s "$publication_evidence/receipt.json"
  test -s "$publication_evidence/stock-v3.json"
  test -s "$zod_evidence/receipt.json"
  test -s "$zod_evidence/claims-shadow.receipt.json"
  test -s "$zod_evidence/stock-v3.json"
  test -s "$zod_evidence/stock.db"
fi

if [[ "${SEMCTX_MUSL_TS_PREBUILD_ONLY:-0}" == 1 ]]; then
  [[ "${SEMCTX_MUSL_TS_RECORD_CLI:-0}" == 0 && "${SEMCTX_MUSL_TS_RECORD_NPM:-0}" == 0 && "$closed_claimless" == 0 ]]
  bundle="$work/private-worker-package"
  mkdir -- "$bundle/libexec/v8-inputs"
  ln -- "$frozen/"{analyzer.js,sdk.json,typescript.js,dependency-free-claim-proof.js} "$probe/inventory.json" "$bundle/libexec/v8-inputs"
  coordinates=(--source "$checkout" --source-head "$(git -C "$checkout" rev-parse --verify HEAD)"
    --fixture "$zod_fixture" --fixture-head bc85638ef017bd7561b2b6332c54492cace2d69e
    --fixture-tree cc36f7adb538b06b1eea12deccc77ed7eddeace6
    --fixture-config-sha256 735ece47fb45dc0dacebe175dd241afc53dad702c2532feed5adf0cf998a214d
    --assets "$bundle" --reference "$zod_evidence" --worker-sha256 "$binary_sha"
    --receipt "$evidence/prebuild.json")
  if [[ "$arm64_test_prebuild" == 1 ]]; then
    ts_extras_reference="$evidence/reference/ts-extras"
    mkdir -p -- "$ts_extras_reference"
    python3 -B "$source_dir/dependency-free-overlay.py" "$checkout" "$frozen" "$binary" "$work/shadow-target" \
      "$fixture" "$ts_extras_reference" unused "$binary_sha" ts-extras-installed-stock
    test ! -s "$ts_extras_reference/bun-version.stderr"
    test "$(cat "$ts_extras_reference/bun-version.exit")" = 0
    rm -- "$ts_extras_reference"/bun-version.{stderr,exit}
    ln -- "$frozen/flat-test-coverage.js" "$bundle/libexec/v8-inputs"
    coordinates+=(--ts-extras-fixture "$fixture" --ts-extras-reference "$ts_extras_reference")
  fi
  helper="$checkout/scripts/native-v8-prebuild-receipt.py"
  intent=()
  if [[ "$arm64_ordinary_prebuild" == 1 ]]; then
    intent+=(--ts-extras-ordinary)
  fi
  python3 -I "$helper" observe "${coordinates[@]}" "${intent[@]}" > "$evidence/prebuild.sha256"
  python3 -I "$helper" verify "${coordinates[@]}" --receipt-sha256 "$(cat "$evidence/prebuild.sha256")"
  exit 0
fi

if [[ "${SEMCTX_MUSL_TS_RECORD_CLI:-0}" == 1 ]]; then
  worker_length="$(stat -c %s "$binary")"
  SEMCTX_PRIVATE_V8_WORKER_SHA256="$binary_sha" \
    SEMCTX_PRIVATE_V8_WORKER_LENGTH="$worker_length" \
    SEMCTX_LEGACY_TS_BUILD_INPUT="$frozen" \
    cargo build --offline --locked --manifest-path "$checkout/rust/app/Cargo.toml" \
      --target-dir "$work/shadow-target" --features "$shadow_features,typescript-v8-dependency-free-record-preview" --bin semctx
  bundle="$work/private-worker-package"
  strip --strip-unneeded -o "$bundle/semctx" "$work/shadow-target/debug/semctx"
  mkdir -- "$bundle/libexec/v8-inputs"
  ln -- "$frozen/"{analyzer.js,sdk.json,typescript.js,dependency-free-claim-proof.js} "$probe/inventory.json" "$bundle/libexec/v8-inputs"
  cli_evidence="$evidence/record-cli"
  mkdir -- "$cli_evidence"
  sha256sum "$bundle/semctx" "$binary" "$bundle/libexec/v8-inputs/"* > "$cli_evidence/package.sha256"
  zod_cli_evidence="$evidence/dependency-free-record-cli"
  mkdir -- "$zod_cli_evidence"
  python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$fixture" "$publication_evidence" "$cli_evidence"
  python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$zod_fixture" "$zod_evidence" "$zod_cli_evidence" --dependency-free
  sha256sum --check "$cli_evidence/package.sha256"
  python3 -I "$checkout/scripts/prepare-native-v8-npm-input.py" \
    --bundle "$bundle" --source-head "$(git -C "$checkout" rev-parse --verify HEAD)" \
    --fixture-head "$(git -C "$zod_fixture" rev-parse --verify HEAD)" \
    --record-receipt "$zod_cli_evidence/receipt.json" --package-checksums "$cli_evidence/package.sha256" \
    --out "$evidence/npm-input.json"
  if [[ "${SEMCTX_MUSL_TS_RECORD_NPM:-0}" == 1 ]]; then
    (
      test "$(node --version)" = v22.12.0
      test "$(npm --version)" = 10.9.0
      npm_replay=$(mktemp -d -- "$work/npm-v8-replay.XXXXXX")
      trap 'rm -rf -- "$npm_replay"' EXIT
      stage="$npm_replay/package"
      consumer="$npm_replay/consumer"
      mkdir -- "$consumer"
      export npm_config_cache="$npm_replay/cache"
      version=$(node -p 'require(process.argv[1]).version' "$checkout/apps/cli/package.json")
      source_head=$(git -C "$checkout" rev-parse --verify HEAD)
      fixture_head=$(git -C "$zod_fixture" rev-parse --verify HEAD)
      stage_proof=(python3 -I "$checkout/scripts/stage-native-v8-npm-replay.py")
      coordinates=("$bundle" "$evidence/npm-input.json" "$source_head" "$fixture_head" "$checkout/LICENSE" "$version")
      "${stage_proof[@]}" stage "${coordinates[@]}" "$stage"
      npm pack --offline --ignore-scripts --json --pack-destination "$consumer" "$stage" > "$consumer/npm-pack.json"
      bun "$checkout/scripts/prepare-preview-consumer.ts" legacy-typescript-v8-record "$stage" "$consumer"
      (cd "$consumer" && npm ci --offline --ignore-scripts --no-audit --no-fund)
      installed="$consumer/node_modules/semctx-private-legacy-typescript-v8-record"
      cmp -- "$stage/package.json" "$installed/package.json"
      "${stage_proof[@]}" verify-installed "${coordinates[@]}" "$installed"
      rm -- "$zod_fixture/.semctx/"{semctx.db,verification-state.json}
      npm_evidence="$evidence/dependency-free-record-npm"
      mkdir -- "$npm_evidence"
      python3 -B "$source_dir/record-cli-witness.py" "$installed" "$zod_fixture" "$zod_evidence" "$npm_evidence" \
        --dependency-free --installed-cli-alias "$consumer/node_modules/.bin/semctx"
      "${stage_proof[@]}" verify-installed "${coordinates[@]}" "$installed"
      cp -- "$consumer/"{npm-pack.json,package-lock.json} "$npm_evidence/"
      sha256sum -- "$consumer/"*.tgz "$evidence/npm-input.json" > "$npm_evidence/archive-input.sha256"
    )
  fi
  if [[ "$closed_claimless" == 1 ]]; then
    (
      proof_member="$bundle/libexec/v8-inputs/closed-claimless-proof.js"
      ln -- "$closed_proof" "$proof_member"
      trap 'rm -- "$proof_member"' EXIT
      for profile in hello sort; do
        closed_fixture="$work/closed-$profile"
        closed_reference="$evidence/closed-$profile-reference"
        closed_evidence="$evidence/closed-$profile-record-cli"
        mkdir -- "$closed_reference" "$closed_evidence"
        bash "$source_dir/prepare-dependency-free-overlay.sh" "$checkout" "$closed_fixture" "$profile"
        python3 -B "$source_dir/dependency-free-overlay.py" \
          "$checkout" "$frozen" "$binary" "$work/shadow-target" "$closed_fixture" "$closed_reference" \
          "$old_userspace" "$binary_sha" "$profile"
        sha256sum "$bundle/semctx" "$binary" "$bundle/libexec/v8-inputs/"* > "$closed_evidence/package.sha256"
        refusal=()
        if [[ "$profile" == sort ]]; then
          refusal+=(--claimful-refusal)
        fi
        python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$closed_fixture" "$closed_reference" \
          "$closed_evidence" --closed-claimless "${refusal[@]}"
        sha256sum --check "$closed_evidence/package.sha256"
      done
      if [[ "$closed_direct_types" == 1 ]]; then
        direct_member="$bundle/libexec/v8-inputs/closed-direct-types-proof.js"
        ln -- "$direct_proof" "$direct_member"
        trap 'rm -- "$proof_member" "$direct_member"' EXIT
        direct_evidence="$evidence/closed-sort-direct-types-record-cli"
        mkdir -- "$direct_evidence"
        sha256sum "$bundle/semctx" "$binary" "$bundle/libexec/v8-inputs/"* > "$direct_evidence/package.sha256"
        python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$work/closed-sort" \
          "$evidence/closed-sort-reference" "$direct_evidence" --closed-direct-types
        sha256sum --check "$direct_evidence/package.sha256"
      fi
    )
    sha256sum --check "$cli_evidence/package.sha256"
  fi
fi
