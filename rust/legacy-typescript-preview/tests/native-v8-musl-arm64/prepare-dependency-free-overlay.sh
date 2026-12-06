#!/usr/bin/env bash
set -euo pipefail
checkout="$1"
zod_fixture="$2"
zod_head=bc85638ef017bd7561b2b6332c54492cace2d69e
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
