#!/usr/bin/env bash
set -euo pipefail

checkout="$(realpath -e "$1")"
work="$(realpath -e "$2")"
evidence="$(realpath -e "$3")"
frozen="$(realpath -e "$4")"
worker="$(realpath -e "$5")"
worker_sha="$6"
app=
if [[ "$7" != --reference-only ]]; then
  app="$(realpath -e "$7")"
fi
archive="$(realpath -e "$8")"
sort="$(realpath -e "$9")"
hello="$(realpath -e "${10}")"
source_dir="$checkout/rust/legacy-typescript-preview/tests/native-v8-musl-arm64"

[[ "$(uname -sm)" == 'Linux x86_64' && "$(bun --version)" == 1.4.3 ]]
[[ "$worker_sha" =~ ^[a-f0-9]{64}$ ]]
test "$(stat -c %s "$worker")" -le 67108864
printf '%s  %s\n' "$worker_sha" "$worker" | sha256sum --check
readelf -h -l -d -V "$worker" > "$evidence/worker-elf.txt"
grep -Eq 'Machine:[[:space:]]+Advanced Micro Devices X86-64' "$evidence/worker-elf.txt"
if grep -Eq '(^[[:space:]]+INTERP|\(NEEDED\)|GLIBC_)' "$evidence/worker-elf.txt"; then
  echo 'Unexpected dynamic loader dependency' >&2
  exit 1
fi
if [[ -n "$app" ]]; then
  bundle="$work/linux-x64-flat-bundle"
  mkdir "$bundle"
  mkdir -p "$bundle/libexec/v8-inputs"
  cp -- "$app" "$bundle/semctx"
  cp -- "$worker" "$bundle/libexec/v8-overlay"
  for member in analyzer.js sdk.json typescript.js flat-claims-proof.js; do
    cp -- "$frozen/$member" "$bundle/libexec/v8-inputs/$member"
  done
  printf '%s  %s\n' "$(cat "$source_dir/driver/flat-claims-proof.sha256")" \
      "$bundle/libexec/v8-inputs/flat-claims-proof.js" | sha256sum --check
  {
    sha256sum "$bundle/semctx" "$bundle/libexec/v8-overlay" "$bundle/libexec/v8-inputs/"*
  } > "$evidence/members.sha256"
fi

test ! -e "$sort/node_modules"
test ! -e "$hello/node_modules"
mkdir "$evidence"/{sort-stock,sort-record,hello-stock,hello-record}
python3 -B "$source_dir/materialize-sort-dependency.py" "$sort" "$archive" > "$evidence/archives.json"
printf '\nnode_modules/\n' >> "$hello/.git/info/exclude"
cp -R -- "$sort/node_modules" "$hello/node_modules"
for profile in sort hello; do
  if [[ "$profile" == sort ]]; then
    fixture="$sort"
    verdict=direct-types
  else
    fixture="$hello"
    verdict=claimless
  fi
  python3 -B "$source_dir/dependency-free-overlay.py" "$checkout" "$frozen" "$worker" "$work" \
    "$fixture" "$evidence/$profile-stock" unused "$worker_sha" "$profile-installed-stock"
  [[ -n "$app" ]] || continue
  python3 -B "$source_dir/record-cli-witness.py" "$bundle" "$fixture" "$evidence/$profile-stock" \
    "$evidence/$profile-record" --flat-dependency --linux-x64-flat-verdict "$verdict"
  sha256sum --check "$evidence/members.sha256"
done
