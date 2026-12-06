#!/usr/bin/env bash
set -euo pipefail
checkout="$1"
fixture="$2"
case "${3:-zod}" in
  zod) repository=causaly/zod-validation-error; head=bc85638ef017bd7561b2b6332c54492cace2d69e ;;
  sort) repository=SanichKotikov/sort-array-objects; head=03eb2100fc59b8f6e57c7e8f205a19a0634a3708 ;;
  hello) repository=AnalystLogic/HelloWorld; head=e791ea71aa83e92ab77ee8aac03a2bf61adfc69b ;;
  *) exit 1 ;;
esac
git -c maintenance.auto=false init -q --template= "$fixture"
git -C "$fixture" -c maintenance.auto=false -c transfer.fsckObjects=true fetch --depth=1 --no-tags "https://github.com/$repository.git" "$head"
git -C "$fixture" -c maintenance.auto=false -c core.autocrlf=false checkout --detach --quiet FETCH_HEAD
test "$(git -C "$fixture" rev-parse --verify HEAD)" = "$head"
mkdir -p -- "$fixture/.git/info" "$fixture/.semctx"
printf '\n.semctx/\n' >> "$fixture/.git/info/exclude"
if [[ "${3:-zod}" != zod ]]; then
  cp "$checkout/packages/core/src/config-defaults-v1.json" "$fixture/.semctx/config.json"
  exit 0
fi
python3 -B - "$checkout/packages/core/src/config-defaults-v1.json" "$fixture/.semctx/config.json" <<'PYCONFIG'
import json
from pathlib import Path
import sys

config = json.loads(Path(sys.argv[1]).read_bytes())
config['include'] = ['lib/**/*.ts']
Path(sys.argv[2]).write_text(json.dumps(config) + '\n', encoding='utf-8')
PYCONFIG
