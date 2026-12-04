#!/usr/bin/env bash
set -e -o pipefail

preview="$RUNNER_TEMP/semctx-python-workspace-preview"
installed="$RUNNER_TEMP/semctx-python-workspace-preview-install"
bun scripts/build-native-preview-package.ts "$preview" --python-workspace-unflagged-preview
mkdir "$installed"
npm pack --offline --ignore-scripts --json --pack-destination "$installed" "$preview" > "$installed/npm-pack.json"
bun scripts/prepare-preview-consumer.ts native "$preview" "$installed"
(cd "$installed" && npm ci --offline --ignore-scripts --no-audit --no-fund)
archives=("$installed"/semctx-native-preview-*.tgz)
packages=("$installed"/node_modules/semctx-native-preview-*)
[[ ${#archives[@]} == 1 && -f "${archives[0]}" && ${#packages[@]} == 1 && -f "${packages[0]}/package.json" ]]
for executable in semctx semctx-mcp; do
  tar -xOf "${archives[0]}" "package/$executable" > "$installed/$executable"
  cmp "$preview/$executable" "$installed/$executable"
  cmp "$installed/$executable" "${packages[0]}/$executable"
done
SEMCTX_WITNESS_PYTHON_UNFLAGGED=1 SEMCTX_WITNESS_PYTHON_UNFLAGGED_READERS=1 \
  SEMCTX_WITNESS_PYTHON_UNFLAGGED_VERIFY_RECORD=1 bun rust/app/tests/python-workspace-first-preview-witness.ts "${packages[0]}/semctx"
bun rust/app/tests/sql-python-first-record-witness.ts "${packages[0]}/semctx"
bun rust/app/tests/sql-python-first-record-witness.ts "${packages[0]}/semctx" --ordinary-preview
proof="$RUNNER_TEMP/semctx-python-workspace-publication"
mkdir "$proof"
inputs=$(bun -e '
  import { preparePinnedPythonAssets } from "./scripts/native-python-assets.ts";
  console.log(preparePinnedPythonAssets(process.cwd(), process.argv[1],
    "rust/app/Cargo.toml", "native-only,python-workspace-unflagged-preview,sql-python-ordinary-record-preview").input);
' -- "$proof")
SEMCTX_PINNED_LEZER_BUILD_INPUT="$inputs" cargo test --locked --manifest-path rust/app/Cargo.toml \
  --features native-only,python-workspace-unflagged-preview,sql-python-ordinary-record-preview --bin semctx workspace_first_revalidates_after_staging
SEMCTX_PINNED_LEZER_BUILD_INPUT="$inputs" cargo test --locked --manifest-path rust/app/Cargo.toml \
  --features native-only,python-workspace-unflagged-preview,sql-python-ordinary-record-preview --bin semctx mixed_repeat_refuses_late_config_semantic_and_database_drift
if [[ "$RUNNER_OS" == Linux ]]; then
  dotenv_fixture="$RUNNER_TEMP/semctx-python-dotenv.git"
  dotenv_bundle="$RUNNER_TEMP/semctx-python-dotenv.bundle"
  dotenv_head=d6c0b9638349a7dd605d60ee555ff60421c1a594
  git init --bare "$dotenv_fixture"
  git -C "$dotenv_fixture" -c transfer.fsckObjects=true fetch --no-tags https://github.com/theskumar/python-dotenv.git "${dotenv_head}:refs/heads/fixture"
  git -C "$dotenv_fixture" symbolic-ref HEAD refs/heads/fixture
  test "$(git -C "$dotenv_fixture" rev-parse --verify HEAD)" = "$dotenv_head"
  git -C "$dotenv_fixture" bundle create "$dotenv_bundle" HEAD refs/heads/fixture
  SEMCTX_WITNESS_PYTHON_UNFLAGGED=1 bun rust/app/tests/python-workspace-first-preview-witness.ts "${packages[0]}/semctx" --dotenv-bundle "$dotenv_bundle"
fi
