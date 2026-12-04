import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { canonicalJson } from "../../../packages/plane-a-internal/src/index";

const native = process.argv[2];
assert(native !== undefined && isAbsolute(native), "expected an absolute path to the native witness");
const temporary = mkdtempSync(join(tmpdir(), "semctx-polyglot-"));
const root = join(temporary, "qualification-partial");
const gitEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(key)),
);
gitEnv.GIT_CONFIG_GLOBAL = join(temporary, "gitconfig");
gitEnv.GIT_CONFIG_NOSYSTEM = "1";
const nativeEnv = process.platform === "win32"
  ? { SystemRoot: process.env.SystemRoot, PATH: join(process.env.SystemRoot ?? "C:\\Windows", "System32") }
  : { PATH: "/usr/bin:/bin" };


function command(args: string[]) {
  const result = Bun.spawnSync(args, { cwd: root, env: gitEnv });
  assert.equal(result.exitCode, 0, result.stderr.toString());
  return result.stdout.toString();
}
function runNative() {
  return Bun.spawnSync([native!, root, "--setup-polyglot"], { env: nativeEnv });
}
function write(path: string, value: string) {
  writeFileSync(join(root, path), value);
}

try {
  mkdirSync(join(root, "src"), { recursive: true });
  const git = ["git", "-c", `core.hooksPath=${temporary}`];
  command([...git, "init", "-q", "-b", "main"]);
  write(".gitignore", ".semctx/\n");
  write("package.json", '{"name":"semctx-qualification-fixture","private":true,"type":"module"}\n');
  const tsconfig = '{"compilerOptions":{"target":"ES2022","module":"ESNext","moduleResolution":"bundler","strict":true,"noEmit":true,"skipLibCheck":true,"types":[]},"include":["src/**/*.ts"]}\n';
  write("tsconfig.json", tsconfig);
  write("src/cart.ts", "export interface CartTotal {\n  subtotalCents: number;\n  taxCents: number;\n}\nexport function computeCartTotal(subtotalCents: number, taxCents: number): CartTotal {\n  return { subtotalCents, taxCents };\n}\n");
  write("src/symbol.ts", "export function oldSymbol(): number {\n  // original comment\n  return 1;\n}\n");
  write("src/service.py", "def service():\n    return 1\n");
  command([...git, "add", "-f", ".gitignore", "package.json", "tsconfig.json", "src"]);
  command([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "qualification"]);
  const cli = [process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts")];
  const setup = JSON.parse(command([...cli, "setup", "--polyglot", "--json"]));
  assert.equal(setup.setupReady, true);
  assert.equal(setup.indexHealth.coverage.status, "partial");
  assert.ok(setup.indexHealth.reasonSummary.includes("NEGATIVE_COMPLETENESS_MISSING"));
  assert.equal(setup.selection.selectedByLanguage.python, 1);

  const database = new Database(join(root, ".semctx/semctx.db"), { readonly: true });
  try {
    function metadata(key: string) {
      const row = database.query<{ value: string }, [string]>("SELECT value FROM meta WHERE key = ?").get(key);
      assert(row !== null, key);
      return JSON.parse(row.value);
    }
    const { sidecar, workspace } = metadata("plane_a_index_snapshot_v1");
    const { analysisInputHash } = metadata("control_index_snapshot_v1");
    interface ProducerRow {
      producer: { identity: string };
      scope: { language: string };
    }
    interface LedgerRow {
      scope: { language: string };
    }
    for (const key of ["capabilityProfiles", "factBatches", "producerResults"]) {
      sidecar[key] = sidecar[key].filter((row: ProducerRow) =>
        row.producer.identity !== "@semantic-context/ts-analyzer" || row.scope.language === "repository");
    }
    sidecar.discoveryLedger = sidecar.discoveryLedger.filter((row: LedgerRow) => row.scope.language !== "typescript");
    workspace.edges = workspace.edges.filter((row: { from: string }) => row.from === "workspace:." || row.from.endsWith(".py"));

    interface GraphNode {
      id: string;
      tags: string | string[];
      evidence: string | unknown[];
      metadata: string | Record<string, unknown>;
    }
    interface GraphEdge extends Omit<GraphNode, "tags"> {
      from: string;
    }
    interface EvidenceRow {
      startLine?: number;
      endLine?: number;
    }
    const nodes = database.query<GraphNode, []>("SELECT id, kind, name, file_path AS filePath, tags, evidence, metadata FROM nodes WHERE file_path LIKE '%.py' ORDER BY id").all();
    const edges = database.query<GraphEdge, []>("SELECT id, kind, from_id AS 'from', to_id AS 'to', evidence, metadata FROM edges ORDER BY id").all()
      .filter((edge) => nodes.some((node) => node.id === edge.from));
    const evidence = database.query<EvidenceRow, []>("SELECT id, file_path AS filePath, start_line AS startLine, end_line AS endLine, source_kind AS sourceKind FROM evidence WHERE file_path LIKE '%.py' ORDER BY id").all();
    for (const row of nodes) row.tags = JSON.parse(row.tags as string);
    for (const row of [...nodes, ...edges]) {
      row.evidence = JSON.parse(row.evidence as string);
      row.metadata = JSON.parse(row.metadata as string);
    }
    for (const row of evidence) {
      if (row.startLine === null) delete row.startLine;
      if (row.endLine === null) delete row.endLine;
    }
    const expected = { sidecarFragment: sidecar, workspaceFragment: workspace, analysisInputHash,
      pythonGraphRows: { graph: { nodes, edges }, evidence } };
    const observed = runNative();
    assert.equal(observed.exitCode, 0, observed.stderr.toString());
    assert.equal(observed.stdout.toString(), canonicalJson(expected) + "\n");
  } finally {
    database.close();
  }

  write("tsconfig.json", '{"extends":"../external.json"}\n');
  assert.match(runNative().stderr.toString(), /unsupported root TypeScript configuration/u);
  write("tsconfig.json", tsconfig);
  write("src/tsconfig.json", tsconfig);
  assert.match(runNative().stderr.toString(), /unsupported workspace manifest or configuration/u);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
