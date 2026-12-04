import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";

const [, , launcher, bunFixture, flavor] = process.argv;
assert.ok(launcher && bunFixture && (flavor === "source" || flavor === "packaged" || flavor === "native-only"));
const cli = resolve("apps/cli/src/index.ts");
const temp = realpathSync(mkdtempSync(join(tmpdir(), "semctx-context-prepare-")));
const root = join(temp, "repository with spaces");
const workspace = join(root, ".semctx");
const packs = join(workspace, "context-packs");
const database = join(workspace, "semctx.db");
const commands = join(temp, "commands");
const gitConfig = join(temp, "gitconfig");
const suffix = process.platform === "win32" ? ".exe" : "";
const nativeExecutable = join(commands, `semctx${suffix}`);
const packagedEntrypoint = join(commands, "semctx.js");
const env = { ...process.env, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1" };
const fallbackMessage = "context fallback sentinel";

function run(args: string[], environment: NodeJS.ProcessEnv = env) {
  const result = Bun.spawnSync(args, { cwd: root, env: environment, stdin: "ignore", stdout: "pipe", stderr: "pipe" });
  return { code: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}

function successful(output: ReturnType<typeof run>) {
  assert.equal(output.code, 0, output.stderr);
  return output.stdout;
}

function git(...args: string[]) {
  successful(run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args]));
}

function reference(...args: string[]) {
  return referenceAt(root, ...args);
}

function native(...args: string[]) {
  return nativeAt(root, ...args);
}

function referenceAt(requestedRoot: string, ...args: string[]) {
  return run([process.execPath, cli, ...args, "--root", requestedRoot, "--json"]);
}

function nativeAt(requestedRoot: string, ...args: string[]) {
  return runNative([...args, "--root", requestedRoot, "--json"]);
}

function runNative(args: string[]) {
  return run([nativeExecutable, ...args], {
    ...env, PATH: [commands, process.env.PATH ?? ""].join(delimiter),
    ...(flavor === "packaged" ? { SEMCTX_EXPECT_ENTRYPOINT: packagedEntrypoint } : {}),
    SEMCTX_LAUNCHER_TEST: fallbackMessage,
  });
}

function taskPack(taskId: string) {
  const db = new Database(database, { readonly: true });
  try {
    return db.query<{ id: string; task_id: string; payload: string; generated_at: string }, [string]>(
      "SELECT id,task_id,payload,generated_at FROM context_packs WHERE id = ?",
    ).get(taskId);
  } finally {
    db.close();
  }
}

function graphAndTasks() {
  const db = new Database(database, { readonly: true });
  try {
    return ["meta", "nodes", "edges", "evidence", "claims", "task_frames"].map(table => db.query(`SELECT * FROM ${table} ORDER BY 1`).all());
  } finally {
    db.close();
  }
}

function record(taskId: string, output: ReturnType<typeof run>) {
  const stdout = successful(output);
  assert.equal(output.stderr, "");
  const pack = JSON.parse(stdout);
  assert.equal(pack.taskFrame.id, taskId);
  assert.match(pack.generatedAt, /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/);
  const stem = taskId.replaceAll(":", "_");
  const persisted = readFileSync(join(packs, `${stem}.json`), "utf8");
  const markdown = readFileSync(join(packs, `${stem}.md`), "utf8");
  assert.equal(persisted, stdout);
  const sqlite = taskPack(taskId);
  assert.deepEqual(sqlite, { id: taskId, task_id: taskId, payload: JSON.stringify(pack), generated_at: pack.generatedAt });
  return {
    stdout: stdout.replace(`"generatedAt": "${pack.generatedAt}"`, '"generatedAt": "<clock>"'),
    markdown: markdown.replace(` at ${pack.generatedAt}\n`, " at <clock>\n"),
    sqlite: sqlite.payload.replace(`"generatedAt":"${pack.generatedAt}"`, '"generatedAt":"<clock>"'),
  };
}

function compare(taskId: string, flags: string[], requestedRoot = root) {
  const before = graphAndTasks();
  const actual = record(taskId, nativeAt(requestedRoot, "context", "prepare", ...flags));
  const referenceRecord = record(taskId, referenceAt(requestedRoot, "context", "prepare", ...flags));
  assert.deepEqual(actual, referenceRecord);
  assert.deepEqual(graphAndTasks(), before);
}

function compareConsole(taskId: string, rootFlags: string[], taskFlags: string[]) {
  const before = graphAndTasks();
  const args = ["context", "prepare", ...taskFlags, ...rootFlags];
  const actual = runNative(args);
  assert.equal(actual.code, 0, actual.stderr);
  const stdout = actual.stdout;
  const stem = taskId.replaceAll(":", "_");
  const actualJson = readFileSync(join(packs, `${stem}.json`), "utf8");
  const nativeEffects = record(taskId, { ...actual, stdout: actualJson });

  const expected = run([process.execPath, cli, ...args]);
  assert.deepEqual(actual, expected);
  const expectedJson = readFileSync(join(packs, `${stem}.json`), "utf8");
  assert.deepEqual(nativeEffects, record(taskId, { ...expected, stdout: expectedJson }));
  assert.match(stdout, /OK context pack written to \.semctx\/context-packs\//);
  assert.deepEqual(graphAndTasks(), before);
}

function priorLinkedArtifacts(taskId: string, extension: "json" | "md") {
  const stem = taskId.replaceAll(":", "_");
  const jsonPath = join(packs, `${stem}.json`);
  const markdown = join(packs, `${stem}.md`);
  const linked = extension === "json" ? jsonPath : markdown;
  const independent = join(workspace, "outside-artifact");
  rmSync(jsonPath, { force: true });
  rmSync(markdown, { force: true });
  writeFileSync(jsonPath, "old JSON");
  writeFileSync(markdown, "old Markdown");
  writeFileSync(independent, "protected target");
  rmSync(linked);
  symlinkSync(independent, linked);
  const db = new Database(database);
  try {
    db.query("UPDATE context_packs SET payload = ? WHERE id = ?").run("previous payload", taskId);
  } finally {
    db.close();
  }
  return { jsonPath, markdown, linked, independent };
}

function linkedEffects(taskId: string, extension: "json" | "md", invoke: (...args: string[]) => ReturnType<typeof run>) {
  const { jsonPath, markdown, linked, independent } = priorLinkedArtifacts(taskId, extension);
  const output = invoke("context", "prepare", taskId);
  assert.equal(output.code, 1, output.stderr);
  assert.match(output.stderr, /CONFIG_INVALID.*linked \.semctx entries are unsupported/);
  assert.equal(lstatSync(linked).isSymbolicLink(), true);
  assert.equal(readFileSync(independent, "utf8"), "protected target");
  const row = taskPack(taskId);
  assert.ok(row);
  const pack = JSON.parse(row.payload);
  assert.equal(pack.taskFrame.id, taskId);
  assert.equal(row.generated_at, pack.generatedAt);
  assert.equal(readFileSync(extension === "json" ? markdown : jsonPath, "utf8"),
    extension === "json" ? "old Markdown" : JSON.stringify(pack, null, 2) + "\n");
  return output;
}

function assertContextDeclinesBeforeWriting(taskId: string) {
  const priorPack = taskPack(taskId);
  assert.ok(priorPack);
  const stem = taskId.replaceAll(":", "_");
  const artifactPaths = [join(packs, `${stem}.json`), join(packs, `${stem}.md`)];
  const priorArtifacts = artifactPaths.map(path => readFileSync(path, "utf8"));
  const declined = native("context", "prepare", taskId);
  if (flavor === "native-only") {
    assert.equal(declined.code, 2);
    assert.equal(declined.stdout, "");
  } else {
    assert.equal(declined.code, 37, declined.stderr);
    assert.equal(declined.stderr, fallbackMessage + "\n");
  }
  assert.deepEqual(taskPack(taskId), priorPack);
  assert.deepEqual(artifactPaths.map(path => readFileSync(path, "utf8")), priorArtifacts);
}

function compareTypeScriptContext() {
  rmSync(packs, { recursive: true, force: true });
  mkdirSync(packs);
  git("rm", "001.sql", "002.sql");
  const declarations = "export function invoiceTotal(amount: number): number { return amount; }\n" +
    "function accountDiscount(amount: number): number { return amount; }\n";
  const source = join(root, "billing.ts");
  writeFileSync(source, declarations);
  git("add", "billing.ts");
  git("commit", "-qm", "TypeScript fixture");
  successful(reference("index", "--record"));
  const typeScriptTask = JSON.parse(successful(native("task", "create", "--text", "Fix invoiceTotal", "--mode", "bugfix")));
  compare(typeScriptTask.id, [typeScriptTask.id]);
  compareConsole(typeScriptTask.id, ["--root", root], [typeScriptTask.id]);

  const configPath = join(workspace, "config.json");
  const originalConfig = readFileSync(configPath, "utf8");
  const config = JSON.parse(originalConfig);
  config.semanticProvider = "cocoindex";
  writeFileSync(configPath, JSON.stringify(config));
  assertContextDeclinesBeforeWriting(typeScriptTask.id);
  writeFileSync(configPath, originalConfig);

  writeFileSync(join(root, "mixed.sql"), "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each account is unique.\n");
  git("add", "mixed.sql");
  git("commit", "-qm", "Add mixed graph");
  successful(reference("index", "--record"));
  assertContextDeclinesBeforeWriting(typeScriptTask.id);

  git("rm", "mixed.sql");
  writeFileSync(source, declarations.replace("return amount;", "return accountDiscount(amount);"));
  git("add", "billing.ts");
  git("commit", "-qm", "Add a call between declarations");
  successful(reference("index", "--record"));
  const db = new Database(database, { readonly: true });
  try {
    assert.ok(db.query("SELECT id FROM edges WHERE kind = 'calls'").get());
  } finally {
    db.close();
  }
  assertContextDeclinesBeforeWriting(typeScriptTask.id);
}

function comparePythonContext() {
  git("rm", "billing.ts");
  mkdirSync(join(root, "src"));
  const source = join(root, "src", "billing.py");
  const declarations = "def invoice_total(amount: int) -> int:\n    return amount\n\n" +
    "def account_discount(amount: int) -> int:\n    return amount\n";
  writeFileSync(source, declarations);
  const configPath = join(workspace, "config.json");
  const config = {
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  };
  writeFileSync(configPath, JSON.stringify(config));
  git("add", "src/billing.py");
  git("add", "-f", ".semctx/config.json");
  git("commit", "-qm", "Python v2 fixture");
  successful(reference("index", "--record"));
  const task = JSON.parse(successful(native("task", "create", "--text", "Fix invoice_total", "--mode", "bugfix")));
  compare(task.id, [task.id]);
  compareConsole(task.id, ["--root", root], [task.id]);
  const pack = JSON.parse(taskPack(task.id)?.payload ?? "{}");
  assert.deepEqual(pack.primaryNodes.map((node: { id: string }) => node.id), ["sym:function:src/billing.py:invoice_total"]);
  assert.deepEqual(pack.secondaryNodes.map((node: { name: string }) => node.name), ["billing.py", "account_discount"]);

  writeFileSync(configPath, JSON.stringify({ ...config, semanticProvider: "cocoindex" }));
  assertContextDeclinesBeforeWriting(task.id);
  writeFileSync(configPath, JSON.stringify(config));

  writeFileSync(source, declarations + "\nclass Invoice:\n    pass\n");
  git("add", "src/billing.py");
  git("commit", "-qm", "Add unsupported Python class");
  successful(reference("index", "--record"));
  const db = new Database(database, { readonly: true });
  try {
    assert.ok(db.query("SELECT id FROM nodes WHERE kind = 'class'").get());
  } finally {
    db.close();
  }
  assertContextDeclinesBeforeWriting(task.id);
}

try {
  mkdirSync(root);
  mkdirSync(commands);
  copyFileSync(launcher, nativeExecutable);
  copyFileSync(bunFixture, join(commands, `bun${suffix}`));
  writeFileSync(packagedEntrypoint, "");
  writeFileSync(gitConfig, "");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "caller-directory"), "");
  writeFileSync(join(root, "001.sql"), "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n-- @constraint invoice-total: Each invoice has a total.\n");
  writeFileSync(join(root, "002.sql"), "CREATE TABLE invoice (id integer);\n-- @constraint invoice-total: Each invoice has a total.\n");
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  git("add", ".");
  git("commit", "-qm", "fixture");
  successful(reference("init"));
  git("add", "-f", ".gitignore", ".semctx/config.json");
  git("commit", "-qm", "configure");
  successful(native("index", "--record"));
  assert.deepEqual(native("context", "prepare"), reference("context", "prepare"));
  assert.deepEqual(native("context", "prepare", "task:00000000"), reference("context", "prepare", "task:00000000"));

  const frame = JSON.parse(successful(native("task", "create", "--text", "Update SQL account-unique", "--mode", "migration")));
  compare(frame.id, [frame.id]);

  const input = join(workspace, "task.json");
  writeFileSync(input, JSON.stringify({
    rawTask: "Describe missing capability\r\nSeparate second line",
    mode: "security", hardInvariants: ["account-unique"], capabilities: ["billing"], riskSurfaces: ["lock contention"],
  }));
  const advanced = JSON.parse(successful(reference("task", "create", "--from-file", input)));
  compare(advanced.id, [advanced.id]);
  compare(advanced.id, []);
  compareConsole(frame.id, ["--root", root], [frame.id]);
  compareConsole(advanced.id, [], []);
  compareConsole(advanced.id, ["--root", "."], []);
  assert.deepEqual(
    runNative(["context", "prepare", "task:00000000"]),
    run([process.execPath, cli, "context", "prepare", "task:00000000"]),
  );

  const originalConfig = readFileSync(join(workspace, "config.json"), "utf8");
  const forcedProvider = JSON.parse(originalConfig);
  forcedProvider.semanticProvider = "cocoindex";
  writeFileSync(join(workspace, "config.json"), JSON.stringify(forcedProvider));
  const priorPack = taskPack(advanced.id);
  const declined = native("context", "prepare", advanced.id);
  if (flavor === "native-only") {
    assert.equal(declined.code, 2);
    assert.equal(declined.stdout, "");
  } else {
    assert.equal(declined.code, 37, declined.stderr);
    assert.equal(declined.stderr, fallbackMessage + "\n");
  }
  assert.equal(taskPack(advanced.id)?.payload, priorPack?.payload);
  writeFileSync(join(workspace, "config.json"), originalConfig);

  if (process.platform !== "win32") {
    const alias = join(temp, "repository alias");
    symlinkSync(root, alias, "dir");
    compare(advanced.id, [advanced.id], alias);
    compareConsole(advanced.id, ["--root", alias], []);
    for (const extension of ["json", "md"] as const) {
      const expected = linkedEffects(advanced.id, extension, reference);
      assert.deepEqual(linkedEffects(advanced.id, extension, native), expected);
      const consoleReference = (...args: string[]) => run([process.execPath, cli, ...args]);
      const consoleNative = (...args: string[]) => runNative(args);
      const expectedConsole = linkedEffects(advanced.id, extension, consoleReference);
      assert.deepEqual(linkedEffects(advanced.id, extension, consoleNative), expectedConsole);
      assert.doesNotMatch(expectedConsole.stdout, /context pack written/);
    }
  }
  compareTypeScriptContext();
  comparePythonContext();
} finally {
  rmSync(temp, { recursive: true, force: true });
}
