import { chmodSync, mkdtempSync, realpathSync, writeFileSync, readFileSync, existsSync, rmSync, symlinkSync, lstatSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { deepStrictEqual, equal, match } from "node:assert/strict";

const root = realpathSync(mkdtempSync(join(tmpdir(), "semctx-first-authored-change-")));
const cli = resolve("apps/cli/src/index.ts");
const [native] = process.argv.slice(2);
if (native !== undefined) equal(isAbsolute(native), true);
const home = (name: string) => join(root, name);
const declaration = home(".semctx/semantic/changes/change.account.sem");
const active = home(".semctx/working/active-change.sem");
const ignore = home(".gitignore");
const policy = ".semctx/*\n!.semctx/semantic/\n!.semctx/semantic/**\n!.semctx/config.json\n";
const environment = { ...process.env, GIT_CONFIG_GLOBAL: home(".git/fixture-config"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1" };

function run(command: string[], env: NodeJS.ProcessEnv = environment) {
  const x = Bun.spawnSync(command, { cwd: root, env });
  return { code: x.exitCode, out: x.stdout.toString(), err: x.stderr.toString() };
}
function git(...args: string[]) {
  const x = run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args]);
  equal(x.code, 0, x.err + x.out);
  return x.out;
}
function args(id: string, draft = false) {
  return ["change", "open", id, "--statement", "Account identity: café", ...(draft ? ["--draft"] : []), "--json"];
}
function bun(id: string, draft = false) {
  return run([process.execPath, cli, ...args(id, draft)]);
}
function rust(id: string, draft = false) {
  if (native === undefined) throw new Error("Missing native executable");
  return run([native, ...args(id, draft)], { ...environment, PATH: "/usr/bin:/bin" });
}
function snapshot() {
  const files = [ignore, home(".semctx/config.json"), home(".semctx/semctx.db"), home(".semctx/verification-state.json")];
  return files.map((path) => {
    const stat = lstatSync(path);
    return [readFileSync(path), stat.ino, stat.mtimeMs];
  });
}
function clear() {
  rmSync(declaration, { force: true });
  rmSync(active, { force: true });
}
try {
  git("init", "-q");
  writeFileSync(environment.GIT_CONFIG_GLOBAL, "");
  git("config", "core.excludesFile", environment.GIT_CONFIG_GLOBAL);
  writeFileSync(ignore, policy);
  writeFileSync(home("schema.sql"), "CREATE TABLE account (id integer primary key);\n");
  git("add", "-f", ".gitignore", "schema.sql");
  git("commit", "-qm", "seed");
  const setup = run([process.execPath, cli, "setup", "--json"]);
  equal(setup.code, 0, setup.err + setup.out);
  writeFileSync(ignore, policy);
  git("add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic");
  git("commit", "-qm", "versioned scaffold");
  const index = run([process.execPath, cli, "index", "--record", "--json"]);
  equal(index.code, 0, index.err + index.out);
  equal(git("status", "--porcelain"), "");
  const before = snapshot();

  for (const draft of [false, true]) {
    const expected = bun("account", draft);
    equal(expected.code, 0, expected.err);
    const raw = readFileSync(declaration, "utf8");
    equal(raw, readFileSync(active, "utf8"));
    equal(raw, `change change.account\n  statement: Account identity: café\n  status: ${draft ? "draft" : "active"}\n  provenance: author\n`);
    match(git("ls-files", "--others", "--exclude-standard"), /semantic\/changes\/change\.account\.sem/);
    equal(git("ls-files", "--others", "--exclude-standard").includes("active-change.sem"), false);
    clear();
    if (native !== undefined) {
      deepStrictEqual(rust("account", draft), expected);
      equal(readFileSync(declaration, "utf8"), raw);
      equal(readFileSync(active, "utf8"), raw);
      clear();
    }
    deepStrictEqual(snapshot(), before);
  }

  const invalid = bun("invariant.account");
  equal(invalid.code, 1);
  match(invalid.err, /ERROR \[INVALID_TASK_INPUT\] invalid change id: invariant\.account/);
  if (native !== undefined) deepStrictEqual(rust("invariant.account"), invalid);
  equal(existsSync(declaration), false);
  equal(existsSync(active), false);

  const pointer = home(".semctx/working");
  symlinkSync(home("schema.sql"), active);
  const unsafe = bun("account");
  equal(unsafe.code, 1);
  match(unsafe.err, /ERROR \[CONFIG_INVALID\] semantic model symlinks are unsupported/);
  deepStrictEqual(JSON.parse(unsafe.out), { path: active });
  if (native !== undefined) deepStrictEqual(rust("account"), unsafe);
  equal(existsSync(declaration), false);
  rmSync(active);

  const protectedIgnore = home(".git/fixture-config");
  rmSync(ignore);
  symlinkSync(protectedIgnore, ignore);
  const unsafePolicy = bun("account");
  equal(unsafePolicy.code, 1);
  match(unsafePolicy.err, /ERROR \[CONFIG_INVALID\] a linked \.gitignore is unsupported/);
  deepStrictEqual(JSON.parse(unsafePolicy.out), { path: ignore });
  if (native !== undefined) deepStrictEqual(rust("account"), unsafePolicy);
  equal(existsSync(declaration), false);
  equal(existsSync(active), false);
  equal(readFileSync(protectedIgnore, "utf8"), "");
  rmSync(ignore);
  writeFileSync(ignore, policy);
  const afterPolicyFixture = snapshot();
  const partialWrite = process.platform === "darwin" || (process.platform === "linux" && process.getuid?.() !== 0);
  if (partialWrite) {
    const macOS = process.platform === "darwin";
    if (macOS) {
      const protect = run(["chflags", "uchg", pointer]);
      equal(protect.code, 0, protect.err);
    } else {
      chmodSync(pointer, 0o555);
    }
    try {
      const expected = bun("account");
      equal(expected.code, 1);
      equal(expected.out, "");
      const operatingSystemError = macOS ? "EPERM: operation not permitted" : "EACCES: permission denied";
      match(expected.err, new RegExp(`ERROR Error: ${operatingSystemError}, open .*active-change\\.sem\\.[a-f0-9]{18}\\.tmp`));
      const raw = readFileSync(declaration, "utf8");
      equal(existsSync(active), false);
      rmSync(declaration);
      if (native !== undefined) {
        const actual = rust("account");
        equal(actual.code, expected.code);
        equal(actual.out, expected.out);
        equal(actual.err, macOS
          ? "ERROR Error: Operation not permitted (os error 1)\n"
          : "ERROR Error: Permission denied (os error 13)\n");
        equal(readFileSync(declaration, "utf8"), raw);
        equal(existsSync(active), false);
      }
    } finally {
      if (macOS) equal(run(["chflags", "nouchg", pointer]).code, 0);
      else chmodSync(pointer, 0o755);
    }
  }
  deepStrictEqual(snapshot(), afterPolicyFixture);
  clear();
  if (native !== undefined) {
    const config = home(".semctx/config.json");
    writeFileSync(config, "{}\n");
    git("add", ".semctx/config.json");
    git("commit", "-qm", "unsupported configuration");
    equal(git("status", "--porcelain"), "");
    const blocked = rust("account");
    equal(blocked.code, 2);
    equal(blocked.out, "");
    equal(existsSync(declaration), false);
    equal(existsSync(active), false);
    equal(readFileSync(config, "utf8"), "{}\n");
  }
  console.log(JSON.stringify({ activeAndDraft: true, exactNamedRefusals: true, evidenceUnchanged: true, partialWrite }));
} finally { rmSync(root, { recursive: true, force: true }); }
