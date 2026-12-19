#!/bin/sh
# Direct verified installer for Semctx on Linux (x64 / arm64).
# Downloads release binaries directly from GitHub Releases (no npm required),
# verifies archive SHA-256 fail-closed, pre-inspects tar entries against tar-slip
# and special files, validates full bundle inventory, writes
# .semctx-bundle-manifest.json, and installs atomically.
set -eu

SEMCTX_REPO="${SEMCTX_REPO:-hoklims/semctx}"
SEMCTX_API_BASE_URL="${SEMCTX_API_BASE_URL:-https://api.github.com}"
SEMCTX_INSTALL_DIR="${SEMCTX_INSTALL_DIR:-$HOME/.local/share/semctx}"
SEMCTX_BIN_DIR="${SEMCTX_BIN_DIR:-$HOME/.local/bin}"
SEMCTX_VERSION="${SEMCTX_VERSION:-}"
SEMCTX_RELEASE_BASE_URL="${SEMCTX_RELEASE_BASE_URL:-}"

fail() {
  printf 'semctx installer error: %s\n' "$1" >&2
  exit 1
}

download_file() {
  url="$1"
  dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL -H "User-Agent: semctx-installer" "$url" -o "$dest" \
      || fail "failed to download $url"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -U "semctx-installer" "$url" -O "$dest" \
      || fail "failed to download $url"
  else
    fail "curl or wget is required to download Semctx releases"
  fi
}

is_valid_sha256() {
  printf '%s\n' "$1" | awk '
    NR == 1 && match($0, /^[0-9a-f]+$/) && RLENGTH == 64 { ok = 1 }
    END { exit(ok ? 0 : 1) }
  '
}

sha256_file() {
  file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    digest="$(sha256sum "$file" | awk '{print tolower($1)}')"
  elif command -v shasum >/dev/null 2>&1; then
    digest="$(shasum -a 256 "$file" | awk '{print tolower($1)}')"
  else
    fail "sha256sum or shasum is required for SHA-256 verification"
  fi
  is_valid_sha256 "$digest" || fail "invalid SHA-256 digest computed for $file"
  printf '%s' "$digest"
}

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"
  if [ "$os" != "Linux" ]; then
    fail "unsupported operating system: $os (install.sh supports Linux x64 and Linux arm64)"
  fi
  case "$arch" in
    x86_64|amd64)
      printf 'linux-x64'
      ;;
    aarch64|arm64)
      printf 'linux-arm64'
      ;;
    *)
      fail "unsupported architecture: $arch (supported: x86_64, aarch64)"
      ;;
  esac
}

validate_version_tag() {
  tag="$1"
  case "$tag" in
    main|master|latest|stable)
      fail "SEMCTX_VERSION must be a tagged release (vX.Y.Z), never '$tag'"
      ;;
  esac
  if ! printf '%s\n' "$tag" | grep -Eq '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?$'; then
    fail "invalid SEMCTX_VERSION '$tag' (expected vX.Y.Z)"
  fi
}

resolve_version() {
  if [ -n "$SEMCTX_VERSION" ]; then
    validate_version_tag "$SEMCTX_VERSION"
    printf '%s' "$SEMCTX_VERSION"
    return
  fi
  api_url="${SEMCTX_API_BASE_URL%/}/repos/${SEMCTX_REPO}/releases/latest"
  meta_file="$1/latest-release.json"
  download_file "$api_url" "$meta_file"
  tag="$(grep -Eo '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' "$meta_file" | head -n 1 | sed 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/')"
  if [ -z "$tag" ]; then
    fail "failed to resolve latest release tag from $api_url"
  fi
  validate_version_tag "$tag"
  printf '%s' "$tag"
}

# mawk-compatible (no {64} interval quantifier) and fail-closed on any malformed non-empty line.
extract_expected_sha256() {
  checksums_file="$1"
  asset_name="$2"
  matches="$(awk -v target="$asset_name" '
    {
      gsub(/\r$/, "", $0)
      if ($0 ~ /^[[:space:]]*$/) next
      if (!match($0, /^[0-9A-Fa-f]+/) || RLENGTH != 64) {
        exit 2
      }
      digest = tolower(substr($0, 1, 64))
      rest = substr($0, 65)
      if (!match(rest, /^[[:space:]]+\*?/)) {
        exit 2
      }
      name = substr(rest, RLENGTH + 1)
      gsub(/[[:space:]]+$/, "", name)
      if (name == "") {
        exit 2
      }
      if (name == target) {
        print digest
      }
    }
  ' "$checksums_file")" || fail "malformed entry in checksums.sha256"

  count="$(printf '%s\n' "$matches" | awk 'NF { c++ } END { print c + 0 }')"
  if [ "$count" -ne 1 ]; then
    fail "expected exactly one verified SHA-256 entry for $asset_name in checksums.sha256 (found $count)"
  fi
  digest="$(printf '%s\n' "$matches" | head -n 1)"
  is_valid_sha256 "$digest" || fail "invalid SHA-256 digest in checksums.sha256 for $asset_name"
  printf '%s' "$digest"
}

preinspect_tar_archive() {
  archive="$1"
  # 1. Inspect raw paths before extraction: reject absolute paths, backslashes, and .. segments.
  tar_paths="$(tar -tzf "$archive")" || fail "failed to list entries in ${archive}"
  [ -n "$tar_paths" ] || fail "archive ${archive} is empty"
  printf '%s\n' "$tar_paths" | awk '
    {
      path = $0
      gsub(/\r$/, "", path)
      if (path == "" || substr(path, 1, 1) == "/" || index(path, "\\") > 0) {
        exit 3
      }
      n = split(path, parts, "/")
      for (i = 1; i <= n; i++) {
        if (parts[i] == "..") {
          exit 3
        }
      }
    }
  ' || fail "archive ${archive} contains unsafe tar path (absolute, backslash, or parent traversal)"

  # 2. Inspect entry types before extraction: allow only regular files (-) and directories (d).
  tar_verbose="$(tar -tvzf "$archive")" || fail "failed to inspect entry modes in ${archive}"
  printf '%s\n' "$tar_verbose" | awk '
    NF > 0 {
      t = substr($1, 1, 1)
      if (t != "-" && t != "d") {
        exit 4
      }
    }
  ' || fail "archive ${archive} contains disallowed entry type (symlink, hardlink, device, or FIFO)"
}

normalize_install_dir() {
  raw="$1"
  [ -n "$raw" ] || fail "SEMCTX_INSTALL_DIR cannot be empty"
  # Strip trailing slashes while refusing filesystem root.
  trimmed="$raw"
  while [ "${#trimmed}" -gt 1 ] && [ "${trimmed%/}" != "$trimmed" ]; do
    trimmed="${trimmed%/}"
  done
  if [ "$trimmed" = "/" ]; then
    fail "SEMCTX_INSTALL_DIR cannot be filesystem root '/'"
  fi
  parent="$(dirname "$trimmed")"
  base="$(basename "$trimmed")"
  if [ -z "$base" ] || [ "$base" = "." ] || [ "$base" = ".." ]; then
    fail "invalid SEMCTX_INSTALL_DIR: $raw"
  fi
  mkdir -p "$parent"
  abs_parent="$(cd "$parent" && pwd -P)"
  if [ "$abs_parent" = "/" ]; then
    printf '/%s' "$base"
  else
    printf '%s/%s' "$abs_parent" "$base"
  fi
}

verify_and_write_bundle_manifest() {
  stage_dir="$1"
  plain_version="$2"
  target="$3"
  asset_name="$4"
  archive_sha="$5"

  # Fail closed on any symbolic link or non-regular/non-directory entry
  bad_entries="$(find "$stage_dir" -type l -o \( ! -type f ! -type d \))"
  if [ -n "$bad_entries" ]; then
    fail "extracted archive contains symbolic links or unsupported entries"
  fi

  [ -d "$stage_dir/bin" ] && [ ! -L "$stage_dir/bin" ] || fail "extracted archive is missing bin/"
  [ -d "$stage_dir/bin/rust-parser" ] && [ ! -L "$stage_dir/bin/rust-parser" ] || fail "extracted archive is missing bin/rust-parser/"
  [ -d "$stage_dir/bin/typescript-lib" ] && [ ! -L "$stage_dir/bin/typescript-lib" ] || fail "extracted archive is missing bin/typescript-lib/"

  for rel in \
    "bin/semctx" \
    "bin/semctx-typescript-indexer" \
    "bin/rust-parser/web-tree-sitter.wasm" \
    "bin/rust-parser/tree-sitter-rust.wasm"
  do
    full="$stage_dir/$rel"
    [ -f "$full" ] && [ ! -L "$full" ] || fail "extracted archive is missing required file $rel"
  done

  chmod 0755 "$stage_dir/bin/semctx" "$stage_dir/bin/semctx-typescript-indexer"

  ts_list_file="$stage_dir/.ts-lib-list.tmp"
  : > "$ts_list_file"
  ts_entries_file="$stage_dir/.ts-lib-entries.tmp"
  find "$stage_dir/bin/typescript-lib" -mindepth 1 -maxdepth 1 > "$ts_entries_file"
  ts_count=0
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    name="$(basename "$entry")"
    if [ -L "$entry" ] || [ ! -f "$entry" ]; then
      rm -f "$ts_list_file" "$ts_entries_file"
      fail "bin/typescript-lib/$name is not a regular file"
    fi
    if ! printf '%s\n' "$name" | grep -Eq '^[A-Za-z0-9._-]+\.d\.ts$'; then
      rm -f "$ts_list_file" "$ts_entries_file"
      fail "bin/typescript-lib/ contains unexpected entry: $name"
    fi
    printf 'bin/typescript-lib/%s\n' "$name" >> "$ts_list_file"
    ts_count=$((ts_count + 1))
  done < "$ts_entries_file"
  rm -f "$ts_entries_file"
  if [ "$ts_count" -eq 0 ]; then
    rm -f "$ts_list_file"
    fail "extracted archive bin/typescript-lib/ directory is empty"
  fi

  files_list="$stage_dir/.bundle-files.tmp"
  {
    printf '%s\n' "bin/semctx"
    printf '%s\n' "bin/semctx-typescript-indexer"
    printf '%s\n' "bin/rust-parser/web-tree-sitter.wasm"
    printf '%s\n' "bin/rust-parser/tree-sitter-rust.wasm"
    cat "$ts_list_file"
  } | LC_ALL=C sort -u > "$files_list"
  rm -f "$ts_list_file"

  manifest_path="$stage_dir/.semctx-bundle-manifest.json"
  {
    printf '{\n'
    printf '  "schemaVersion": 1,\n'
    printf '  "version": "%s",\n' "$plain_version"
    printf '  "target": "%s",\n' "$target"
    printf '  "archiveAsset": "%s",\n' "$asset_name"
    printf '  "archiveSha256": "%s",\n' "$archive_sha"
    printf '  "files": {\n'
    first=1
    while IFS= read -r rel; do
      [ -n "$rel" ] || continue
      digest="$(sha256_file "$stage_dir/$rel")"
      if [ "$first" -eq 1 ]; then
        first=0
      else
        printf ',\n'
      fi
      printf '    "%s": "%s"' "$rel" "$digest"
    done < "$files_list"
    printf '\n  }\n'
    printf '}\n'
  } > "$manifest_path"
  rm -f "$files_list"
}

main() {
  target="$(detect_target)"
  install_dir="$(normalize_install_dir "$SEMCTX_INSTALL_DIR")"
  install_parent="$(dirname "$install_dir")"

  work_dir="$(mktemp -d "${install_parent}/.semctx-install.XXXXXX")"
  cleanup() {
    rm -rf "$work_dir"
  }
  trap cleanup EXIT
  trap 'cleanup; exit 130' INT
  trap 'cleanup; exit 143' TERM

  version_tag="$(resolve_version "$work_dir")"
  plain_version="${version_tag#v}"
  asset="semctx-${version_tag}-${target}.tar.gz"

  if [ -n "$SEMCTX_RELEASE_BASE_URL" ]; then
    base_url="${SEMCTX_RELEASE_BASE_URL%/}"
  else
    base_url="https://github.com/${SEMCTX_REPO}/releases/download/${version_tag}"
  fi

  checksums_file="$work_dir/checksums.sha256"
  archive_file="$work_dir/$asset"
  download_file "${base_url}/checksums.sha256" "$checksums_file"
  expected_sha="$(extract_expected_sha256 "$checksums_file" "$asset")"

  download_file "${base_url}/${asset}" "$archive_file"
  actual_sha="$(sha256_file "$archive_file")"
  if [ "$actual_sha" != "$expected_sha" ]; then
    fail "SHA-256 mismatch for ${asset}: expected ${expected_sha}, got ${actual_sha}"
  fi

  preinspect_tar_archive "$archive_file"

  stage_dir="$work_dir/stage"
  mkdir -p "$stage_dir"
  tar -xzf "$archive_file" -C "$stage_dir" || fail "failed to extract ${asset}"

  verify_and_write_bundle_manifest "$stage_dir" "$plain_version" "$target" "$asset" "$actual_sha"

  # Atomic swap into canonical install_dir (same filesystem via install_parent)
  backup_dir=""
  if [ -L "$install_dir" ]; then
    rm -f "$install_dir"
  elif [ -e "$install_dir" ]; then
    backup_dir="${install_parent}/.semctx-backup.$$"
    rm -rf "$backup_dir"
    mv "$install_dir" "$backup_dir"
  fi

  if ! mv "$stage_dir" "$install_dir"; then
    if [ -n "$backup_dir" ] && [ -e "$backup_dir" ]; then
      mv "$backup_dir" "$install_dir" || true
    fi
    fail "failed to install bundle atomically into $install_dir"
  fi

  if [ -n "$backup_dir" ] && [ -e "$backup_dir" ]; then
    rm -rf "$backup_dir"
  fi

  mkdir -p "$SEMCTX_BIN_DIR"
  tmp_link="${SEMCTX_BIN_DIR}/.semctx-link.$$"
  rm -f "$tmp_link"
  ln -s "$install_dir/bin/semctx" "$tmp_link"
  mv -f "$tmp_link" "$SEMCTX_BIN_DIR/semctx"

  printf 'Installed semctx %s (%s) into %s\n' "$version_tag" "$target" "$install_dir"
  printf 'Symlinked CLI entrypoint at %s/semctx\n' "$SEMCTX_BIN_DIR"
}

if [ "${SEMCTX_INSTALL_SOURCE_ONLY:-0}" != "1" ]; then
  main "$@"
fi
