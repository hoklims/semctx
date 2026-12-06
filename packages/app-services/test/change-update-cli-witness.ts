import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { loadActiveChange, loadModelWithWorking } from "@semantic-context/semantic-engine";

const [scenario, format, ...extra] = process.argv.slice(2);
assert(extra.length === 0 && (format === undefined || format === "--text" || format === "--implicit-root"));
assert.ok(scenario, "missing change update scenario");
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-update-model-")));
const root = join(scratch, "repository");
const changes = ".semctx/semantic/changes/change.account.sem";
const active = ".semctx/working/active-change.sem";
const contract = "change change.account\n  statement: Before update\n  status: active\n  provenance: derived\n  serves: goal.old\n  unknown: unknown.account\n  tag: existing\n";
const authoring = {
  unknown: "unknown unknown.account\n  statement: Establish account behavior\n  status: declared\n  provenance: author\n  proved_by: evidence.account\n",
  evidence: "evidence evidence.account\n  statement: Account behavior checked\n  status: tested\n  provenance: author\n",
};
const hash = "sha256:" + "a".repeat(64);
const patch: Record<string, unknown> = {};
const options: string[] = [];
const write = (path: string, value: string) => writeFileSync(join(root, path), value);
const collect = (directory: string, prefix = ""): Record<string, string> =>
  Object.fromEntries(readdirSync(directory, { withFileTypes: true })
    .sort((a, b) => a.name < b.name ? -1 : a.name === b.name ? 0 : 1)
    .flatMap(entry => {
      const location = join(directory, entry.name);
      const path = prefix + entry.name;
      return entry.isDirectory() ? Object.entries(collect(location, path + "/")) : [[path, readFileSync(location, "utf8")]];
    }));
let id = "change.account";
try {
  mkdirSync(join(root, ".semctx/semantic/changes"), { recursive: true });
  mkdirSync(join(root, ".semctx/working"));
  if (scenario !== "missing" && scenario !== "overlay-only") {
    write(changes, scenario === "metadata-target" ? contract +
      `  appliesAtLevel: 3\n  target target.sample 7 ${hash}\n  meta: z=data\n  meta: a=earlier\n`
      : contract);
  }
  if (["active", "additive", "overlay", "overlay-only", "prove", "unproved", "verified", "invalid-status"].includes(scenario ?? "")) {
    write(active, ["overlay", "overlay-only"].includes(scenario ?? "") ? contract.replace("Before update", "Overlay statement") : contract);
  }
  if (scenario === "different-active") write(active, contract.replace("change.account", "change.other"));
  if (scenario === "active" || scenario === "different-active") {
    patch.statement = "Refined statement"; options.push("--statement", String(patch.statement));
    options.push("--provenance", "agent");
  } else if (scenario === "additive") {
    patch.lifecycle = "partial";
    patch.addServes = ["goal.b", "goal.old", "goal.a"];
    patch.addPreserves = ["invariant.b", "invariant.a"];
    patch.addRequires = ["evidence.account"];
    patch.addUnknowns = ["unknown.new", "unknown.account"];
    patch.addLinks = ["sym:account", "src/x.sql", "file:src/x.sql", "test:account"];
    patch.addTags = ["zeta", "existing", "beta", "😀", ""];
    options.push("--status", "partial", "--serves", " goal.b, goal.old,goal.a ",
      "--preserves", "invariant.b,invariant.a", "--requires", "evidence.account",
      "--unknown", "unknown.new,unknown.account", "--link", "sym:account,src/x.sql,file:src/x.sql,test:account",
      "--tag", "zeta,existing,beta,😀,,beta");
  } else if (scenario === "prove" || scenario === "unproved") {
    write(".semctx/semantic/unknowns.sem", authoring.unknown);
    write(".semctx/semantic/evidence.sem", scenario === "prove" ? authoring.evidence : authoring.evidence.replace("tested", "proposed"));
    patch.resolveUnknowns = ["unknown.account"];
    options.push("--resolve-unknown", " unknown.account,unknown.account ");
  } else if (scenario === "metadata-target") {
    patch.addTags = ["new"];
    options.push("--tag", "new");
  } else if (scenario === "verified" || scenario === "invalid-status") {
    patch.lifecycle = scenario === "verified" ? "verified" : "bogus";
    options.push("--status", String(patch.lifecycle));
  } else if (scenario === "missing") id = "change.missing";
  else assert.ok(scenario === "overlay" || scenario === "overlay-only", scenario);

  const observed = loadModelWithWorking(root).model;
  const input = {
    id, provenance: "author", patch, change: observed.changes.find(change => change.id === id) ?? null,
    nodes: observed.nodes, activeId: loadActiveChange(root)?.id ?? null,
  };
  const before = collect(root);
  const candidate = process.env["SEMCTX_CHANGE_UPDATE_NATIVE"];
  const env: typeof process.env = { ...process.env, NO_COLOR: "1" };
  const gitOnly = join(scratch, "git-only");
  if (candidate !== undefined) {
    mkdirSync(gitOnly);
    if (process.platform !== "win32") {
      const git = Bun.which("git");
      assert.ok(git);
      symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
    }
    for (const executable of ["bun", "node"]) assert.equal(Bun.which(executable, { PATH: gitOnly }), null);
    for (const key of Object.keys(env)) {
      if (key.toLowerCase() === "path") delete env[key];
    }
    env.PATH = gitOnly;
  }
  const front = candidate === undefined
    ? [process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts")]
    : [candidate];
  const argv = [...front, "change", "update", id, ...options];
  if (format !== "--text") argv.push("--json");
  if (format !== "--implicit-root") argv.push("--root", root);
  const cli = Bun.spawnSync(argv,
    { cwd: root, env, stdout: "pipe", stderr: "pipe", timeout: 10_000 });
  const after = collect(root);
  const result = {
    exit: cli.exitCode,
    stdout: cli.stdout.toString(),
    stderr: cli.stderr.toString(),
    contract: after[changes] ?? null,
    active: after[active] ?? null,
  };
  if (result.exit !== 0) assert.deepEqual(after, before);
  const unaffected = (state: Record<string, string>) => Object.entries(state)
    .filter(([path]) => path !== changes && path !== active);
  assert.deepEqual(unaffected(after), unaffected(before));
  console.log(JSON.stringify({result, before, input}));
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
