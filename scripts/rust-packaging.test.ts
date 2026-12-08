import { expect, test } from "bun:test";
import { cpSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createGlobSelectionConfig } from "@semantic-context/core";
import { initWorkspace } from "@semantic-context/repository-store";
import { SAMPLE_RUST_REPO } from "@semantic-context/test-fixtures";

const repository = resolve(import.meta.dir, "..");

function run(root: string, args: string[], expectedExitCode = 0): string {
  const result = Bun.spawnSync(args, { cwd: root, stdout: "pipe", stderr: "pipe" });
  if (result.exitCode !== expectedExitCode) {
    throw new Error(
      `${args.join(" ")} (${result.exitCode}, expected ${expectedExitCode}): ${new TextDecoder().decode(result.stdout).slice(0, 500)} ${new TextDecoder().decode(result.stderr).slice(0, 500)}`,
    );
  }
  return new TextDecoder().decode(result.stdout);
}

test("packaged native CLI and plugin continue refusing .rs through the TypeScript indexer", () => {
  run(repository, [process.execPath, "scripts/build-cli-package.ts"]);

  const root = mkdtempSync(join(tmpdir(), "semctx-native-rust-refusal-"));
  const pluginCopy = mkdtempSync(join(tmpdir(), "semctx-native-plugin-rust-refusal-"));
  try {
    cpSync(SAMPLE_RUST_REPO, root, { recursive: true });
    writeFileSync(join(root, ".gitignore"), ".semctx/\ntarget/\n");
    run(root, ["git", "init", "-q"]);
    run(root, ["git", "add", "."]);
    run(root, ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture"]);
    initWorkspace(root, { ...createGlobSelectionConfig(root), include: ["**/*.rs"], languages: { rust: "on" } });

    const node = Bun.which("node") ?? "node";
    for (const entrypoint of [
      join(repository, "apps/cli/dist/index.js"),
      join(repository, "plugins/claude-code/dist/semctx.js"),
    ]) {
      const refused = Bun.spawnSync([node, entrypoint, "index", "--json"], {
        cwd: root,
        stdout: "pipe",
        stderr: "pipe",
      });
      expect(refused.exitCode).toBe(1);
      expect(new TextDecoder().decode(refused.stderr)).toContain("Rust sources require the native Rust analyzer");
    }

    cpSync(join(repository, "apps/cli/dist"), join(pluginCopy, "dist"), { recursive: true });
    const exe = process.platform === "win32" ? ".exe" : "";
    rmSync(join(pluginCopy, "dist", "bin", `semctx${exe}`));
    const missingCli = Bun.spawnSync([node, join(pluginCopy, "dist", "index.js"), "--version"], {
      cwd: root,
      stdout: "pipe",
      stderr: "pipe",
    });
    expect(missingCli.exitCode).not.toBe(0);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(pluginCopy, { recursive: true, force: true });
  }
}, 180_000);
