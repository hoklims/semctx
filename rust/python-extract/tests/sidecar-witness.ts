import { analyzePlaneARuntime } from "../../../packages/app-services/src/plane-a-runtime";
import { loadConfig } from "../../../packages/repository-store/src/index";
import { discoverRepository } from "../../../packages/ts-analyzer/src/discovery";
import { canonicalJson, type PlaneAFact } from "../../../packages/plane-a-internal/src/index";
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
  write("unsupported_marker.py", "# @contract outside-slice: preserve state\ndef unrelated(): pass\n");
  const outsideMarker = runNative();
  assert.equal(outsideMarker.exitCode, 1);
  assert.match(outsideMarker.stderr.toString(), /^Error: GraphMarker\s*$/u);
  rmSync(join(root, "unsupported_marker.py"));

  write("capability_context.py", "class Billing:\n    # @tag critical @tag audit\n    # @boundedContext billing\n    # @capability collect-payment: Collect payment 💳\n    # @invariant collect-payment: Keep the ledger balanced\n    def settle(self):\n        return 1\n");
  write("tests/test_billing.py", "# @boundedContext billing\ndef test_settle(): pass\n");
  git(["add", "-f", "capability_context.py", "tests/test_billing.py"]);
  git(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "named capability and context"]);
  const markers = checkParity();
  const markerPath = "capability_context.py";
  const markerBatch = markers.factBatches.find((batch) => batch.scope.selectedPaths[0] === markerPath);
  assert.ok(markerBatch);
  const markerEvidence = [{ filePath: markerPath, startLine: 6, endLine: 7, sourceKind: "code" }];
  const markedSymbol = markerBatch.facts.find((fact) => fact.factType === "node" && fact.id === "sym:function:capability_context.py:Billing.settle");
  assert.ok(markedSymbol && markedSymbol.factType === "node");
  assert.deepEqual(markedSymbol.tags, ["audit", "critical"]);
  assert.deepEqual(markedSymbol.metadata, { scope: "Billing" });
  assert.equal(markedSymbol.boundedContext, "billing");
  for (const [id, tags, metadata, relation] of [
    ["cap:collect-payment", ["from-code"], { statement: "Collect payment 💳" }, "implements_capability"],
    ["bc:billing", [], {}, "belongs_to"],
    ["inv:collect-payment", ["from-code"], { statement: "Keep the ledger balanced" }, "constrained_by"],
  ] as const) {
    const node: PlaneAFact | undefined = markerBatch.facts.find((fact) => fact.factType === "node" && fact.id === id);
    assert.ok(node && node.factType === "node");
    assert.equal(node.filePath, undefined);
    assert.deepEqual(node.tags, tags);
    assert.deepEqual(node.metadata, metadata);
    assert.deepEqual(node.evidence, markerEvidence);
    const edge: PlaneAFact | undefined = markerBatch.facts.find((fact) => fact.factType === "edge" && fact.kind === relation && fact.to === id);
    assert.ok(edge && edge.factType === "edge");
    assert.equal(edge.from, markedSymbol.id);
    assert.equal(edge.provenance, undefined);
    assert.deepEqual(edge.evidence, markerEvidence);
  }
  const testBatch = markers.factBatches.find((batch) => batch.scope.selectedPaths[0] === "tests/test_billing.py");
  assert.ok(testBatch?.facts.some((fact) => fact.factType === "node" && fact.id === "bc:billing" &&
    fact.evidence.some((evidence) => evidence.sourceKind === "test")));
  const markerProfiles = markers.capabilityProfiles.filter((profile) => profile.scope.selectedPaths[0] === markerPath);
  assert.ok(markerProfiles.some((profile) => profile.factKind === "capability") && markerProfiles.some((profile) => profile.factKind === "bounded_context"));
  assert.ok(markerProfiles.every((profile) => !profile.negativeEvidenceEligible));

  write("conflicting_capability.py", "# @capability collect-payment: Discard payment\ndef conflicting(): pass\n");
  const markerConfig = loadConfig(root);
  const conflicting = analyzePlaneARuntime(markerConfig, discoverRepository(markerConfig)).sidecar.factBatches
    .flatMap((batch) => batch.facts)
    .filter((fact) => fact.factType === "node" && fact.id === "cap:collect-payment");
  assert.equal(conflicting.length, 2);
  assert.ok(conflicting.every((fact) => fact.factType === "node" && fact.metadata.statement === undefined &&
    fact.tags.includes("statement-divergent")));
  const conflictingRun = runNative();
  assert.equal(conflictingRun.exitCode, 1);
  assert.match(conflictingRun.stderr.toString(), /^Error: GraphMarkerConflict\s*$/u);
  rmSync(join(root, "conflicting_capability.py"));

  for (const [path, content] of [
    ["multiple_contexts.py", "# @boundedContext billing\n# @boundedContext shipping\ndef multiple(): pass\n"],
    ["context_statement.py", "# @boundedContext billing: unsupported statement\ndef annotated(): pass\n"],
    ["noncanonical_context.py", "# @boundedContext Billing_Region\ndef alias(): pass\n"],
    ["capability_without_statement.py", "# @capability collect-payment\ndef empty_statement(): pass\n"],
  ] as const) {
    write(path, content);
    const refused = runNative();
    assert.equal(refused.exitCode, 1, path);
    assert.match(refused.stderr.toString(), /^Error: GraphMarker\s*$/u);
    rmSync(join(root, path));
  }

  write("terminal_open.py", "from external import *\r\ndef retained(): return 1\r\ndef truncated(\r\n");
  write("pep695.py", "type Alias[T] = list[T]\ndef selected[T](value: T) -> T:\n    return value\n");
  write("pep701.py", 'def selected():\n    return f"{1 # comment\n}"\n');
  git(["add", "-f", "terminal_open.py", "pep695.py", "pep701.py"]);
  git(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "truncated and Python 3.12 declarations"]);
  const malformed = checkParity();
  const truncatedPath = "terminal_open.py";
  const truncatedLedger = malformed.discoveryLedger.find((entry) => entry.candidateIdentity === `python:${truncatedPath}`);
  assert.deepEqual(truncatedLedger?.analysisReasons, [
    "parse-error:4:Lezer reported an error node; extraction for this construct is incomplete",
    "star-import:1:Star imports do not expose deterministic imported names",
    "unresolved-import:1:external:*",
  ]);
  const truncated = malformed.factBatches.find((batch) => batch.scope.selectedPaths[0] === truncatedPath);
  assert.ok(truncated);
  const functions = truncated.facts.flatMap((fact) =>
    fact.factType === "node" && fact.kind === "function" ? [[fact.name, fact.evidence]] : []);
  assert.deepEqual(functions, [
    ["retained", [{ filePath: truncatedPath, startLine: 2, endLine: 2, sourceKind: "code" }]],
    ["truncated", [{ filePath: truncatedPath, startLine: 3, endLine: 3, sourceKind: "code" }]],
  ]);
  const truncatedProfiles = malformed.capabilityProfiles.filter((profile) => profile.scope.selectedPaths[0] === truncatedPath);
  assert.ok(truncatedProfiles.length > 0);
  assert.ok(truncatedProfiles.every((profile) =>
    profile.completenessClaim === "partial" && profile.label === "partial" && !profile.negativeEvidenceEligible));
  for (const path of ["pep695.py", "pep701.py"]) {
    assert.deepEqual(malformed.discoveryLedger.find((row) => row.candidateIdentity === `python:${path}`)?.analysisReasons, []);
  }

  for (const [path, content, referenceReasonCount] of [
    ["empty_body.py", "def empty():\n", 1],
    ["two_body_errors.py", "def retained():\n    broken = \n    other = \n    return 1\n", 2],
    ["pep696.py", "def outside[T = int](value: T) -> T:\n    return value\n", 1],
    ["not_terminal.py", "def broken(\ndef retained(): return 1\n", 1],
  ] as const) {
    write(path, content);
    const parsedMalformed = loadConfig(root);
    const referenceMalformed = analyzePlaneARuntime(parsedMalformed, discoverRepository(parsedMalformed));
    const reasons = referenceMalformed.sidecar.discoveryLedger.find((row) => row.candidateIdentity === `python:${path}`)?.analysisReasons;
    assert.equal(reasons?.filter((reason) => reason.startsWith("parse-error:")).length, referenceReasonCount);
    const refused = runNative();
    assert.equal(refused.exitCode, 1);
    assert.match(refused.stderr.toString(), /^Error: Syntax\s*$/u);
    rmSync(join(root, path));
  }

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
