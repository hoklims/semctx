import { analyzePlaneARuntime } from "../../../packages/app-services/src/plane-a-runtime";
import { loadConfig } from "../../../packages/repository-store/src/index";
import { discoverRepository } from "../../../packages/ts-analyzer/src/discovery";
import { canonicalJson } from "../../../packages/plane-a-internal/src/index";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";

const native = process.argv[2];
assert(native !== undefined && isAbsolute(native), "expected an absolute path to the native witness");
const temporary = mkdtempSync(join(tmpdir(), "semctx-python-"));
const root = join(temporary, "python-fixture");
const gitEnv = Object.fromEntries(
  Object.entries(process.env).filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name)),
);
gitEnv.GIT_CONFIG_GLOBAL = join(temporary, "gitconfig");
gitEnv.GIT_CONFIG_NOSYSTEM = "1";
const nativeEnv = process.platform === "win32"
  ? { SystemRoot: process.env.SystemRoot, PATH: join(process.env.SystemRoot ?? "C:\\Windows", "System32") }
  : { PATH: "/usr/bin:/bin" };

const config = {
  version: 2,
  selectionMode: "globs-v1",
  languages: { python: "on" },
  include: ["**/*.py"],
  exclude: [],
  docsDirs: [],
  migrationsDirs: [],
  testGlobs: [],
  semanticProvider: "none",
  blockingRules: [],
};
try {
  function write(path: string, value: string): void {
    writeFileSync(join(root, path), value);
  }
  function git(args: string[]): void {
    const { exitCode, stderr } = Bun.spawnSync([
      "git", "-c", `core.hooksPath=${temporary}`, "-C", root, ...args,
    ], { env: gitEnv });
    assert.equal(exitCode, 0, stderr.toString());
  }
  function runNative() {
    return Bun.spawnSync([native!, root], { env: nativeEnv });
  }
  function checkParity() {
    const parsed = loadConfig(root);
    const discovery = discoverRepository(parsed);
    const { sidecar, workspaceProjection } = analyzePlaneARuntime(parsed, discovery);
    const run = runNative();
    assert.equal(run.exitCode, 0, run.stderr.toString());
    assert.equal(run.stdout.toString(), canonicalJson({ sidecar, workspaceProjection }) + "\n");
    return sidecar;
  }

  mkdirSync(join(root, ".semctx"), { recursive: true });
  git(["init", "-q"]);
  write(".semctx/config.json", JSON.stringify(config));
  write(".gitignore", ".semctx/\n");
  git(["add", "-f", ".gitignore"]);
  git(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "empty"]);
  checkParity();

  mkdirSync(join(root, "distribution"));
  mkdirSync(join(root, "packages"));
  mkdirSync(join(root, "tests"));
  mkdirSync(join(root, "pkg"));
  write("entry.py", "import external\n");
  write("pkg/__init__.py", "");
  write("pkg/module.py", "# @tag budget\r\nclass Domain:\r\n    def run(self): pass\r\n    def run(self): pass\r\n");
  write("tests/test_domain.py", "from pkg import module\nimport pkg.module\n");
  write("test_named.py", "from pkg import module\n");
  write("distribution/ignored.txt", "only Python is selected");
  git(["add", "-f", "entry.py", "pkg", "tests", "test_named.py", "distribution/ignored.txt"]);
  git(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "sources"]);
  checkParity();

  write("external_star.py", "from external import *\ndef retained_external(): return 1\n");
  write("local_star.py", "from pkg.module import *\ndef retained_local(): return 1\n");
  git(["add", "-f", "external_star.py", "local_star.py"]);
  git(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "external and local star imports"]);
  const star = checkParity();
  const limitation = "star-import:1:Star imports do not expose deterministic imported names";
  for (const [path, name, reasons, destination] of [
    ["external_star.py", "retained_external", [limitation, "unresolved-import:1:external:*"], undefined],
    ["local_star.py", "retained_local", [limitation], "mod:pkg/module.py"],
  ] as const) {
    const ledger = star.discoveryLedger.filter((entry) => entry.candidateIdentity === `python:${path}`);
    assert.equal(ledger.length, 1);
    assert.deepEqual(ledger[0]?.analysisReasons, reasons);
    const profiles = star.capabilityProfiles.filter((profile) => profile.scope.selectedPaths[0] === path);
    assert.ok(profiles.length > 0);
    for (const profile of profiles) {
      assert.equal(profile.completenessClaim, "partial");
      assert.equal(profile.label, "partial");
      assert.equal(profile.negativeEvidenceEligible, false);
    }
    const facts = star.factBatches.filter((batch) => batch.scope.selectedPaths[0] === path).flatMap((batch) => batch.facts);
    assert.ok(facts.some((fact) => fact.factType === "node" && fact.name === name));
    const imports = facts.flatMap((fact) => fact.factType === "edge" && fact.kind === "imports" ? [fact.to] : []);
    assert.deepEqual(imports, destination === undefined ? [] : [destination]);
  }
  write("nested_star.py", "if True:\n    from pkg.module import *\n");
  const nested = runNative();
  assert.equal(nested.exitCode, 1);
  assert.match(nested.stderr.toString(), /^Error: Import\s*$/u);
  rmSync(join(root, "nested_star.py"));
  write("runtime_star.py", "from importlib import *\n");
  const runtime = runNative();
  assert.equal(runtime.exitCode, 1);
  assert.match(runtime.stderr.toString(), /^Error: RuntimeImport\s*$/u);
  rmSync(join(root, "runtime_star.py"));

  write("named_invariant.py", "# @tag ingest\r\n# @invariant preserve-state: Garder l’état 😀\r\n@audit\r\ndef preserve():\r\n    return 1\r\n");
  git(["add", "-f", "named_invariant.py"]);
  git(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "named invariant"]);
  const invariant = checkParity();
  const invariantBatch = invariant.factBatches.find((batch) => batch.scope.selectedPaths[0] === "named_invariant.py");
  assert.ok(invariantBatch);
  const statementEvidence = [{ filePath: "named_invariant.py", startLine: 4, endLine: 5, sourceKind: "code" }];
  const invariantNode = invariantBatch.facts.find((fact) => fact.factType === "node" && fact.id === "inv:preserve-state");
  assert.ok(invariantNode && invariantNode.factType === "node");
  assert.deepEqual(invariantNode.evidence, statementEvidence);
  assert.deepEqual(invariantNode.tags, ["from-code"]);
  assert.deepEqual(invariantNode.metadata, { statement: "Garder l’état 😀" });
  assert.equal(invariantNode.filePath, undefined);
  const constrainedBy = invariantBatch.facts.find((fact) => fact.factType === "edge" && fact.kind === "constrained_by");
  assert.ok(constrainedBy && constrainedBy.factType === "edge");
  assert.equal(constrainedBy.from, "sym:function:named_invariant.py:preserve");
  assert.equal(constrainedBy.to, "inv:preserve-state");
  assert.equal(constrainedBy.provenance, undefined);
  assert.deepEqual(constrainedBy.evidence, statementEvidence);
  const preserve = invariantBatch.facts.find((fact) => fact.factType === "node" && fact.id === constrainedBy.from);
  assert.ok(preserve && preserve.factType === "node");
  assert.deepEqual(preserve.tags, ["ingest"]);
  assert.ok(invariant.capabilityProfiles.some((profile) => profile.scope.selectedPaths[0] === "named_invariant.py" &&
    profile.factKind === "invariant" && profile.label === "structural" && profile.negativeEvidenceEligible === false));

  write("tests/test_invariant.py", "# @invariant preserve-state: Garder l’état 😀\ndef test_preserve(): pass\n");
  checkParity();
  rmSync(join(root, "tests/test_invariant.py"));
  write("conflicting_invariant.py", "# @invariant preserve-state: discard state\ndef contrary(): pass\n");
  const parsed = loadConfig(root);
  const contested = analyzePlaneARuntime(parsed, discoverRepository(parsed)).sidecar.factBatches
    .flatMap((batch) => batch.facts)
    .filter((fact) => fact.factType === "node" && fact.id === "inv:preserve-state");
  assert.equal(contested.length, 2);
  assert.ok(contested.every((fact) => fact.factType === "node" && fact.metadata.statement === undefined &&
    fact.tags.includes("statement-divergent")));
  const conflict = runNative();
  assert.equal(conflict.exitCode, 1);
  assert.match(conflict.stderr.toString(), /^Error: GraphMarkerConflict\s*$/u);
  rmSync(join(root, "conflicting_invariant.py"));
  write("unsupported_marker.py", "# @capability outside-slice: preserve state\ndef unrelated(): pass\n");
  const outsideMarker = runNative();
  assert.equal(outsideMarker.exitCode, 1);
  assert.match(outsideMarker.stderr.toString(), /^Error: GraphMarker\s*$/u);
  rmSync(join(root, "unsupported_marker.py"));

  write(".semctx/config.json", JSON.stringify({ ...config, exclude: ["tests/**"] }));
  assert.notEqual(runNative().exitCode, 0);
  write(".semctx/config.json", JSON.stringify(config));
  write("pyproject.toml", "[project]\nname = 'fixture'\n");
  assert.notEqual(runNative().exitCode, 0);
  rmSync(join(root, "pyproject.toml"));

  if (process.platform === "win32") {
    const target = join(temporary, "outside");
    mkdirSync(target);
    writeFileSync(join(target, "outside.py"), "assert False\n");
    const junction = join(root, "outside");
    const created = Bun.spawnSync(["cmd", "/d", "/c", "mklink", "/J", junction, target]);
    assert.equal(created.exitCode, 0, created.stderr.toString());
    assert.notEqual(runNative().exitCode, 0);
    rmSync(junction);
  } else {
    writeFileSync(join(temporary, "outside.py"), "assert False\n");
    symlinkSync(join(temporary, "outside.py"), join(root, "outside.py"));
    assert.notEqual(runNative().exitCode, 0);
  }
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
