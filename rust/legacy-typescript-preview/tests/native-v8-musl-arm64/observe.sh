#!/usr/bin/env bash
set -euo pipefail

case "${RUNNER_OS:-}/${RUNNER_ARCH:-}/$(uname -m)" in
  Linux/ARM64/aarch64)
    machine=aarch64
    platform=linux/arm64
    archive_bytes=39991615
    archive_sha=620108c725df43cbe9b7c400ffeb1b61478be3c4ea88732f90a29bf925e0eaf4
    builder=docker.io/library/rust@sha256:594694ee6b07747b63b5c265be2616b62e814180b66227e2c18c6ee85e4136be
    old_userspace=quay.io/pypa/manylinux2014_aarch64@sha256:d89ab181c09f5a25372e3c4afa0e2d08e17f0a9feb5d94d94194b5fd9f5dcace
    ;;
  Linux/X64/x86_64)
    [[ "${SEMCTX_MUSL_TS_X64_DIAGNOSTIC:-0}" == 1 && "${SEMCTX_MUSL_TS_OVERLAY:-0}" == 1 ]]
    machine=x86_64
    platform=linux/amd64
    archive_bytes=42044887
    archive_sha=cedde7aa6698a955432dd04c3b0b4fcf6d956edfabb60dc08cd2894f96bdcd61
    builder=docker.io/library/rust@sha256:e98196986adced5602f6e21c54babdbf2a8700400c7a78868324a3630e0c5d15
    old_userspace=quay.io/pypa/manylinux2014_x86_64@sha256:e41a4e96b1e908740d0664bcaba34455a81c7219f0c0b3e093abdc058a52f551
    ;;
  *) exit 1 ;;
esac
export SEMCTX_MUSL_PLATFORM="$platform"
target="${machine}-unknown-linux-musl"
source_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
attempt="$1"
mkdir -- "$attempt"
evidence="$attempt/evidence"
work="$attempt/work"
mkdir -- "$evidence" "$work" "$work/cache" "$work/payload"
cp -R -- "$source_dir/driver" "$work/driver"
mv -- "$work/driver/Cargo.toml.fixture" "$work/driver/Cargo.toml"
exec > >(tee "$evidence/run.log") 2>&1
git rev-parse --verify HEAD > "$evidence/source-head.txt"

archive_name="librusty_v8_release_$target.a.gz"
bindings_name="src_binding_release_$target.rs"
release=https://github.com/denoland/rusty_v8/releases/download/v158.0.0
icu_commit=2a51536dfb3b448bdf3dae70c782ea2879c90904
download=(curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --max-time 120)

"${download[@]}" --max-filesize "$archive_bytes" --output "$work/$archive_name" "$release/$archive_name"
"${download[@]}" --max-filesize 40239 --output "$work/$bindings_name" "$release/$bindings_name"
[[ "$(stat -c %s "$work/$archive_name")" == "$archive_bytes" ]]
[[ "$(stat -c %s "$work/$bindings_name")" == 40239 ]]
(
  cd -- "$work"
  sha256sum --check <<PINS
$archive_sha  $archive_name
2fbe95aeae129a215b01f5934443be1091f12bd8fc7d3e5a599e8e1c52f41403  $bindings_name
PINS
)
"${download[@]}" --max-filesize 15000000 --output "$work/icu.b64" \
  "https://chromium.googlesource.com/chromium/deps/icu/+/$icu_commit/common/icudtl.dat?format=TEXT"
base64 --decode "$work/icu.b64" > "$work/driver/icu78.dat"
[[ "$(git hash-object "$work/driver/icu78.dat")" == 146f0614fb92d9d9826cc536da756ab4639265b2 ]]
[[ "$(stat -c %s "$work/driver/icu78.dat")" == 10824576 ]]
printf 'e1ed8f674bb8449731b79cae956042da59f9ecbd37c8d3f86586a22b4836e5b2  %s\n' "$work/driver/icu78.dat" | sha256sum --check
sha256sum "$work/$archive_name" "$work/$bindings_name" "$work/driver/icu78.dat" "$work/driver/Cargo.lock" "$work/driver/src/main.rs" > "$evidence/inputs.sha256"

docker pull --platform "$platform" "$builder"
docker pull --platform "$platform" "$old_userspace"
build_env=(--rm --pull=never --platform "$platform" --mount "type=bind,src=$work,dst=/work" --workdir /work/driver -e CARGO_HOME=/work/cache -e "SEMCTX_MUSL_TARGET=$target" -e "SEMCTX_MUSL_MACHINE=$machine")
docker run "${build_env[@]}" "$builder" sh -ec '
  test "$(uname -m)" = "$SEMCTX_MUSL_MACHINE"
  test "$(rustc -V | cut -d " " -f2)" = 1.95.0
  rustc -Vv
  rustup target list --installed | grep -Fx "$SEMCTX_MUSL_TARGET"
  cc --version
  cargo fetch --locked --target "$SEMCTX_MUSL_TARGET"
'
if [[ "$platform" == linux/arm64 && "${SEMCTX_MUSL_TS_PREBUILD_ONLY:-0}" != 1 ]]; then
  docker run "${build_env[@]}" --network=none --read-only --tmpfs /tmp \
    -e "RUSTY_V8_ARCHIVE=/work/$archive_name" -e "RUSTY_V8_SRC_BINDING_PATH=/work/$bindings_name" \
    -e 'RUSTFLAGS=-C target-feature=+crt-static' "$builder" sh -ec '
    compiler_runtime=$(cc -print-libgcc-file-name)
    test -f "$compiler_runtime"
    sha256sum "$compiler_runtime"
    nm -g --defined-only "$compiler_runtime" | grep -E "[[:space:]]T[[:space:]]+__clear_cache$"
    cargo rustc --locked --offline --release --target aarch64-unknown-linux-musl --bin semctx-v8-musl-arm64-diagnostic -- -C "link-arg=$compiler_runtime"
    cp target/aarch64-unknown-linux-musl/release/semctx-v8-musl-arm64-diagnostic /work/payload/v8-smoke
'
  binary="$work/payload/v8-smoke"
  readelf -h -l -d -V "$binary" > "$evidence/elf.txt"
  grep -Eq 'Machine:[[:space:]]+AArch64' "$evidence/elf.txt"
  if grep -Eq '(^[[:space:]]+INTERP|\(NEEDED\)|GLIBC_)' "$evidence/elf.txt"; then
    echo 'Unexpected dynamic loader dependency' >&2
    exit 1
  fi
  sha256sum "$binary" > "$evidence/elf.sha256"
  printf 'builder=%s\nold-userspace=%s\n' "$builder" "$old_userspace" > "$evidence/images.txt"
  docker run --rm --pull=never --platform "$platform" --network=none --read-only \
    --mount "type=bind,src=$work/payload,dst=/payload,readonly" "$old_userspace" sh -ec '
    uname -srm
    getconf GNU_LIBC_VERSION
    test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.17"
    positive_status=0
    positive=$(env -i PATH= LC_ALL=C TZ=UTC /payload/v8-smoke 2>&1) || positive_status=$?
    printf "%s\n" "$positive"
    if test "$positive_status" -ne 0; then
      printf "V8 probe exited %s\n" "$positive_status"
      exit "$positive_status"
    fi
    test "$positive" = "v8=15.8.62.23-rusty intl=sv:-1"
    status=0
    negative=$(env -i PATH= LC_ALL=C TZ=UTC /payload/v8-smoke --invalid-icu 2>&1) || status=$?
    printf "%s\n" "$negative"
    test "$status" = 1
    test "$negative" = "ICU data rejected"
' | tee "$evidence/observation.txt"
fi

if [[ "${SEMCTX_MUSL_TS_OVERLAY:-0}" == 1 ]]; then
  bash "$source_dir/observe-overlay.sh" "$work" "$evidence" "$builder" "$old_userspace" "$archive_name" "$bindings_name"
fi
