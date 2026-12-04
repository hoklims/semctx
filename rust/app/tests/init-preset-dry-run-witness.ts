import assert from "node:assert/strict";
import { lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const [binary, ...extra] = process.argv.slice(2);
assert(binary && extra.length === 0, "expected the Unix native preset dry-run alias");
assert(process.platform === "darwin" || process.platform === "linux");
assert.equal(Bun.version, "1.4.3");

const alias = resolve(binary);
const cli = resolve(import.meta.dir, "../../../apps/cli/src/index.ts");
const top = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-init-preset-dry-run-")));
const emptyPath = join(top, "bin");
const environment = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !/^(?:GIT$|GIT_|GCM_|SEMCTX_)/iu.test(key)),
);
const env = { ...environment, PATH: emptyPath, NO_COLOR: "1" };

function observe(command: string[], args: string[], root: string) {
  const result = Bun.spawnSync([...command, ...args, "--root", root], {
    cwd: top, env, stdout: "pipe", stderr: "pipe", timeout: 15_000,
  });
  assert.equal(result.signalCode, undefined, "preset CLI terminated by a signal");
  return { exit: result.exitCode, stdout: result.stdout, stderr: result.stderr };
}

function snapshot(root: string) {
  return readdirSync(root).sort().map((name): unknown => {
    const path = join(root, name);
    const stat = lstatSync(path, { bigint: true });
    const data = stat.isSymbolicLink() ? readlinkSync(path)
      : stat.isDirectory() ? snapshot(path) : readFileSync(path).toString("base64");
    return { name, mode: stat.mode, inode: stat.ino, mtime: stat.mtimeNs, data };
  });
}

function write(path: string, value: string | Buffer) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, value);
}

try {
  mkdirSync(emptyPath);
  assert.equal(Bun.which("bun", { PATH: emptyPath }), null);
  const reference = [process.execPath, cli];
  const args = ["init", "--preset", "github-claude", "--dry-run", "--json"];
  const fixtures = [
    "pristine", "initialized", "existing-force", "invalid-ignore-utf8",
    "linked-config", "linked-host", "linked-ignore", "linked-opt-in", "linked-opt-out",
    "wrong-target-type", "wrong-parent-type", "linked-ancestor-file", "linked-ancestor-directory",
  ] as const;
  for (const fixture of fixtures) {
    const current = join(top, fixture);
    const root = join(current, "repository");
    const outside = join(current, "outside");
    mkdirSync(root, { recursive: true });
    mkdirSync(outside);
    const target = join(outside, "sentinel");
    writeFileSync(target, "untouched content\n");
    const options = [];
    if (fixture === "initialized") {
      const initialized = observe(reference, ["init", "--json"], root);
      assert.equal(initialized.exit, 0, initialized.stderr.toString());
    }
    if (fixture === "existing-force") {
      for (const name of [".semctx/config.json", ".github/workflows/semctx.yml",
        ".claude/semctx.md", ".devcontainer/devcontainer.json"]) {
        write(join(root, name), "existing authored bytes\n");
      }
      write(join(root, ".gitignore"), "# keep\r\n.semctx/\r\n");
      options.push("--force", "--with-devcontainer");
    }
    if (fixture === "invalid-ignore-utf8") {
      write(join(root, ".gitignore"), Buffer.from([0x80, 0xff, 0x0a]));
    }
    if (fixture === "wrong-target-type") {
      mkdirSync(join(root, ".claude/semctx.md"), { recursive: true });
    }
    if (fixture === "wrong-parent-type") {
      write(join(root, ".github"), "not a directory");
    }
    if (fixture === "linked-config" || fixture === "linked-host" || fixture === "linked-ignore"
      || fixture === "linked-opt-in" || fixture === "linked-opt-out") {
      const path = fixture === "linked-config" ? ".semctx/config.json"
        : fixture === "linked-host" ? ".claude/semctx.md"
          : fixture === "linked-ignore" ? ".gitignore" : ".devcontainer/devcontainer.json";
      mkdirSync(dirname(join(root, path)), { recursive: true });
      symlinkSync(fixture === "linked-config" ? join(outside, "missing") : target, join(root, path));
      if (fixture === "linked-opt-in") options.push("--with-devcontainer");
    }
    if (fixture === "linked-ancestor-file" || fixture === "linked-ancestor-directory") {
      const path = join(outside, "workflows/semctx.yml");
      if (fixture === "linked-ancestor-file") write(path, "ordinary outside file\n");
      else mkdirSync(path, { recursive: true });
      symlinkSync(outside, join(root, ".github"));
    }

    const before = snapshot(current);
    const bun = observe(reference, [...args, ...options], root);
    assert.deepEqual(snapshot(current), before, `${fixture}: Bun effects`);
    const native = observe([alias], [...args, ...options], root);
    assert.deepEqual(snapshot(current), before, `${fixture}: native effects`);
    if (fixture === "linked-ancestor-file" || fixture === "linked-ancestor-directory") {
      assert.equal(bun.exit, 1, fixture);
      assert.match(bun.stderr.toString(), fixture === "linked-ancestor-file"
        ? /linked \.semctx entries are unsupported/u : /preset targets must be regular files/u);
      assert.equal(native.exit, 2, fixture);
      assert.equal(native.stdout.toString(), "", fixture);
      assert.equal(native.stderr.toString(), "semctx: command or repository outside native preview scope\n", fixture);
    } else {
      assert.deepEqual(native, bun, fixture);
    }
  }
} finally {
  rmSync(top, { recursive: true, force: true });
}
