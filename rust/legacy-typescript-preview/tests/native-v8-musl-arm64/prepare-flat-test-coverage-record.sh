set -eu

checkout="$1"
retained="$2"
root="$3"
evidence="$4"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_OPTIONAL_LOCKS=0
test "$(bun --version)" = 1.4.3
git init -q --template= "$root"
mkdir -p "$root/src" "$root/test" "$root/.semctx" "$root/.git/info" "$root/node_modules"
cp -- "$checkout/packages/core/src/config-defaults-v1.json" "$root/.semctx/config.json"
printf 'node_modules/\n.semctx/\n' > "$root/.gitignore"
printf '{"name":"test-coverage-fixture","version":"0.0.0","type":"module"}\n' > "$root/package.json"
cat > "$root/src/direct.ts" <<'TS'
export type SortOrder = 'asc' | 'desc';
export function rank() {return 1;}
TS
printf "export {rank} from './direct.js';\n" > "$root/src/index.ts"
cat > "$root/test/rank.ts" <<'TS'
import {expectTypeOf} from 'expect-type';
import {rank} from '../src/index.js';
expectTypeOf(rank()).toBeNumber();
TS
printf '{"include":["."],"compilerOptions":{"noEmit":true}}\n' > "$root/test/tsconfig.json"
test -d "$retained/node_modules/expect-type"
test ! -L "$retained/node_modules/expect-type"
cp -R -- "$retained/node_modules/expect-type" "$root/node_modules/"
diff -qr -- "$retained/node_modules/expect-type" "$root/node_modules/expect-type"
git -C "$root" add -- .gitignore package.json src test
git -C "$root" -c user.name='Semctx fixture' -c user.email=fixture@example.test \
  -c core.hooksPath=/dev/null commit -qm fixture
test -z "$(git -C "$root" status --porcelain --untracked-files=all)"
(
  cd -- "$root"
  BUN_RUNTIME_TRANSPILER_CACHE_PATH=0 bun --no-install "$checkout/apps/cli/src/index.ts" \
    index --record --json --workers 1 > "$evidence/stock-index.stdout" 2> "$evidence/stock-index.stderr"
)
printf '0\n' > "$evidence/stock-index.exit"
head="$(git -C "$root" rev-parse --verify HEAD)"
printf '{"fixtureHead":"%s"}\n' "$head" > "$evidence/receipt.json"
mv -- "$root/.semctx/semctx.db" "$evidence/stock.db"
mv -- "$root/.semctx/verification-state.json" "$evidence/stock-v3.json"
test -z "$(git -C "$root" status --porcelain --untracked-files=all)"
