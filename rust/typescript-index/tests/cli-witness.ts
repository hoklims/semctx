import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { SqliteRepositoryReader } from "../../../packages/repository-store/src/store";
import { canonicalJson, type PlaneASidecarV1 } from "../../../packages/plane-a-internal/src/index";
import { referenceSidecarForNativeCoordinates } from "./sidecar-oracle";

const checkout = fileURLToPath(new URL("../../../", import.meta.url));
const [mode, scenario] = process.argv.slice(2);
assert.ok(mode === "reference" || mode === "candidate");
assert.ok(scenario);

const source: Record<string, string> = {
  "leaf.ts": "export function leaf(): number { return 42; }\n",
  "facade.ts": "export { leaf as publicName } from './leaf';\n",
  "main.ts": "import { publicName as renamed } from './facade';\nexport function entry() { return renamed(); }\n",
};
switch (scenario) {
  case "aliased-reexport":
    break;
  case "qualification-fixture":
    for (const name of Object.keys(source)) delete source[name];
    source["cart.ts"] = "export interface CartTotal {\n  subtotalCents: number;\n  taxCents: number;\n}\nexport function computeCartTotal(subtotalCents: number, taxCents: number): CartTotal {\n  return { subtotalCents, taxCents };\n}\n";
    source["symbol.ts"] = "export function oldSymbol(): number {\n  // original comment\n  return 1;\n}\n";
    break;
  case "repeated-calls":
    source["main.ts"] = "import { publicName as renamed } from './facade';\nexport function entry() { renamed(); return renamed(); }\n";
    break;
  case "excluded-legacy":
    source["aside.js"] = "export const ignored = 1;\n";
    source["aside.py"] = "ignored = 1\n";
    source["aside.rs"] = "const IGNORED: u32 = 1;\n";
    source["aside.txt"] = "No producer selected this text.\n";
    break;
  case "exported-types":
    source["leaf.ts"] += "export interface Résumé { count: number }\nexport type Result = Résumé;\ntype Internal = string;\n";
    break;
  case "test-coverage":
    source["leaf.test.ts"] = "import { leaf } from './leaf';\nleaf();\n";
    break;
  case "star-chain":
    source["outer.ts"] = "export * from './facade';\n";
    source["main.ts"] = "import { publicName as renamed } from './outer';\nexport function entry() { return renamed(); }\nexport function shadow(renamed: () => number) { return renamed(); }\n";
    break;
  case "namespace-import":
    source["main.ts"] = "import * as facade from './facade';\nexport function entry() { return facade.publicName(); }\n";
    source["leaf.ts"] += "export class Carrier { value = 2; }\nexport enum Mode { Ready }\n";
    break;
  case "unsupported-marker":
    source["leaf.ts"] = "/** @invariant a-limit: Limit is stable. */\n" + source["leaf.ts"];
    break;
  default:
    assert.fail(`unknown scenario: ${scenario}`);
}

const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-ts-fixture-")));
const root = join(temporary, "ts-project");
try {
  mkdirSync(join(root, "src"), { recursive: true });
  const files = Object.fromEntries(Object.entries(source).map(([name, text]) => [join(root, "src", name), text]));
  for (const [file, text] of Object.entries(files)) writeFileSync(file, text);
  if (scenario === "qualification-fixture") {
    writeFileSync(join(root, "package.json"), '{"name":"semctx-qualification-fixture","private":true,"type":"module"}\n');
    writeFileSync(join(root, "tsconfig.json"), '{"compilerOptions":{"target":"ES2022","module":"ESNext","moduleResolution":"bundler","strict":true,"noEmit":true,"skipLibCheck":true,"types":[]},"include":["src/**/*.ts"]}\n');
  }
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(temporary, "CHECK-CASE"), "");
  const gitConfig = join(temporary, "gitconfig");
  writeFileSync(gitConfig, "");
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/i.test(name)));
  const env = { ...environment, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GOPORT_LIB_PARSE_SNAPSHOT: "0", GOPORT_LIB_SNAPSHOT: "0" };
  function run(args: string[], stdin?: Buffer, runtimePath?: string) {
    const executionEnvironment = runtimePath === undefined ? env : { ...env, PATH: runtimePath };
    return Bun.spawnSync(args, { cwd: root, env: executionEnvironment, stdin: stdin ?? "ignore", stdout: "pipe", stderr: "pipe" });
  }
  function check(args: string[], stdin?: Buffer, runtimePath?: string) {
    const result = run(args, stdin, runtimePath);
    assert.equal(result.exitCode, 0, `${args[0]}: ${result.stdout.toString()} ${result.stderr.toString()}`);
    return result.stdout;
  }
  const cli = [process.execPath, join(checkout, "apps/cli/src/index.ts")];
  check(["git", "init", "-q"]);
  check(["git", "add", "--", "."]);
  check(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "fixture"]);
  check([...cli, "init"]);
  check([...cli, "index", "--record"]);
  const reader = SqliteRepositoryReader.openExisting(join(root, ".semctx", "semctx.db"));
  const reference = { graph: reader.loadGraph(), evidence: reader.loadEvidence(), claims: reader.loadClaims() };
  const rawIndexSnapshot = reader.getMeta("plane_a_index_snapshot_v1");
  const rawControlSnapshot = reader.getMeta("control_index_snapshot_v1");
  reader.close();
  const ordered = <Item extends { id: string }>(items: Item[]) => items.toSorted((a, b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
  const expected = {
    graph: { nodes: ordered(reference.graph.nodes), edges: ordered(reference.graph.edges) },
    evidence: ordered(reference.evidence),
    claims: ordered(reference.claims),
  };
  function normalize(value: unknown): unknown {
    return JSON.parse(JSON.stringify(value), (key, entry: unknown) => key === "root" && entry === root ? "$FIXTURE_ROOT" : entry);
  }
  let observed: unknown = expected;
  if (mode === "candidate") {
    const compiler = process.env["SEMCTX_TYPESCRIPT_COMPILER"];
    const projection = process.env["SEMCTX_TYPESCRIPT_PROJECTION"];
    const preview = process.env["SEMCTX_TYPESCRIPT_PREVIEW"];
    const sidecarParity = process.env["SEMCTX_TYPESCRIPT_SIDECAR"] === "1";
    const sdk = join(checkout, "tools/rust-ts-r0/sdk/sdk-input.json");
    const caseMode = existsSync(join(temporary, "check-case")) ? "case-insensitive" : "case-sensitive";
    let analyze: string[];
    if (preview === undefined) {
      assert.equal(sidecarParity, false);
      assert.ok(compiler && projection);
      analyze = [projection, "analyze", caseMode, root, compiler, sdk];
    } else {
      analyze = [preview, sidecarParity ? "analyze-preview-snapshot" : "analyze-preview", caseMode, root];
    }
    const captures = process.env["SEMCTX_TYPESCRIPT_CAPTURE_DIR"];
    if (captures !== undefined) {
      assert.ok(compiler && projection);
      const descriptor = join(temporary, "request.json");
      writeFileSync(descriptor, check([projection, "capture", caseMode, root]));
      const batch = check([compiler, "--batch", descriptor, sdk]);
      const { schema_version, profile, terminal, complete, facts } = JSON.parse(batch.toString());
      const input = { schema_version, profile, terminal, complete, facts: facts.map(({ record, payload }: { record: string; payload: unknown }) => ({ record, payload })) };
      writeFileSync(join(captures, `${scenario}.stdin`), `${canonicalJson(normalize(input))}\n`);
    }
    const runtimePath = process.env["SEMCTX_TYPESCRIPT_RUNTIME_PATH"];
    if (scenario === "unsupported-marker") {
      assert.ok(reference.claims.some(claim => claim.kind === "invariant"));
      const refused = run(analyze, undefined, runtimePath);
      assert.notEqual(refused.exitCode, 0);
      assert.equal(refused.stdout.length, 0);
      assert.match(refused.stderr.toString(), /unsupported node kind invariant/);
    } else {
      const actual = JSON.parse(check(analyze, undefined, runtimePath).toString());
      if (sidecarParity) {
        assert.ok(preview && rawIndexSnapshot && rawControlSnapshot);
        const suffix = process.platform === "win32" ? ".exe" : "";
        const bytes = readFileSync(join(dirname(preview), `semctx-r0-probe${suffix}`));
        const digest = createHash("sha256").update(bytes).digest("hex");
        const source = JSON.parse(readFileSync(join(checkout, "tools/rust-ts-r0/provenance.json"), "utf8")) as { composition: { compiler_version: string } };
        const version = source.composition.compiler_version;
        const producer = { identity: "@semantic-context/ts-analyzer/experimental-native-r0", version: `${version}/sha256:${digest}` };
        const legacy = JSON.parse(rawIndexSnapshot) as { sidecar: PlaneASidecarV1; workspace: unknown };
        assert.equal(actual.analysisInputHash, JSON.parse(rawControlSnapshot).analysisInputHash);
        assert.deepEqual(actual.workspace, legacy.workspace);
        assert.deepEqual(actual.sidecar, referenceSidecarForNativeCoordinates(legacy.sidecar, producer, version));
        observed = actual.rows;
      } else {
        observed = actual;
      }
      assert.deepEqual(observed, expected);
    }
  }
  process.stdout.write(`${canonicalJson(normalize(observed))}\n`);
} finally {
  rmSync(temporary, { force: true, recursive: true });
}
