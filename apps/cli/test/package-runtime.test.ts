import { afterAll, describe, expect, test } from "bun:test";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { SAMPLE_REPO } from "@semantic-context/test-fixtures";
import packageJson from "../package.json";

const cliRoot = resolve(import.meta.dir, "..");
const repoRoot = resolve(cliRoot, "..", "..");
const foreignRoot = mkdtempSync(join(tmpdir(), "semctx-npm-package-"));
const npmCache = join(foreignRoot, "npm-cache");
let packedTarball: string | undefined;

afterAll(() => {
  rmSync(foreignRoot, { recursive: true, force: true });
  if (packedTarball !== undefined) rmSync(packedTarball, { force: true });
});

function run(
  command: string[],
  cwd: string,
  env?: Record<string, string | undefined>,
): {
  code: number;
  out: string;
  err: string;
} {
  const process = Bun.spawnSync(command, { cwd, env, stdout: "pipe", stderr: "pipe" });
  return {
    code: process.exitCode ?? 1,
    out: new TextDecoder().decode(process.stdout),
    err: new TextDecoder().decode(process.stderr),
  };
}

function envWithoutBun(): Record<string, string | undefined> {
  const bunExe = process.platform === "win32" ? "bun.exe" : "bun";
  const pathValue = (process.env.PATH ?? "")
    .split(delimiter)
    .filter((entry) => entry.length > 0 && !existsSync(join(entry, bunExe)))
    .join(delimiter);
  return { ...process.env, PATH: pathValue };
}

describe("published npm CLI package", () => {
  test("packs and installs a portable CLI whose npm bin runs outside the checkout", () => {
    const exeSuffix = process.platform === "win32" ? ".exe" : "";
    const pack = run(["npm", "--cache", npmCache, "pack", "--json", "--silent"], cliRoot);
    expect(pack.code, pack.err).toBe(0);
    type PackedPackage = {
      filename: string;
      files: Array<{ path: string }>;
    };
    const packJson = JSON.parse(pack.out) as PackedPackage[] | Record<string, PackedPackage>;
    const packed = Array.isArray(packJson) ? packJson : Object.values(packJson);
    expect(packed).toHaveLength(1);
    packedTarball = join(cliRoot, packed[0]!.filename);
    expect(existsSync(packedTarball)).toBe(true);
    expect(packed[0]!.files.some((file) => file.path === "dist/index.js")).toBe(true);
    expect(packed[0]!.files.some((file) => file.path === `dist/bin/semctx${exeSuffix}`)).toBe(true);
    expect(packed[0]!.files.some((file) => file.path === `dist/bin/semctx-mcp${exeSuffix}`)).toBe(true);
    expect(
      packed[0]!.files.some((file) => file.path === `dist/bin/semctx-typescript-indexer${exeSuffix}`),
    ).toBe(true);
    expect(packed[0]!.files.some((file) => file.path === "package.json")).toBe(true);

    const installRoot = join(foreignRoot, "consumer");
    mkdirSync(installRoot, { recursive: true });
    writeFileSync(join(installRoot, "package.json"), '{"name":"consumer","private":true}\n');
    const install = run(
      ["npm", "--cache", npmCache, "install", "--offline", "--ignore-scripts", "--no-audit", "--no-fund", packedTarball],
      installRoot,
    );
    expect(install.code, install.err).toBe(0);
    const semctxBin = join(
      installRoot,
      "node_modules",
      ".bin",
      process.platform === "win32" ? "semctx.cmd" : "semctx",
    );
    expect(existsSync(semctxBin)).toBe(true);

    const installed = join(installRoot, "node_modules", "semctx", "dist");
    const bundle = readFileSync(join(installed, "index.js"), "utf8");
    expect(bundle.startsWith("#!/usr/bin/env node\n")).toBe(true);
    expect(bundle.includes(repoRoot.replaceAll("\\", "\\\\"))).toBe(false);
    expect(existsSync(join(installed, "bin", `semctx${exeSuffix}`))).toBe(true);
    expect(existsSync(join(installed, "bin", `semctx-mcp${exeSuffix}`))).toBe(true);
    expect(existsSync(join(installed, "bin", `semctx-typescript-indexer${exeSuffix}`))).toBe(true);
    const libs = readdirSync(join(installed, "bin", "typescript-lib"))
      .filter((name) => name.startsWith("lib") && name.endsWith(".d.ts"));
    expect(libs.length).toBeGreaterThan(90);

    const nodeOnlyEnv = envWithoutBun();
    const help = run([semctxBin, "--version"], installRoot, nodeOnlyEnv);
    expect(help.code, help.err).toBe(0);
    expect(help.out.trim()).toBe(packageJson.version);

    const target = join(foreignRoot, "project");
    cpSync(SAMPLE_REPO, target, {
      recursive: true,
      filter: (source) => !source.includes(".semctx") && !source.includes("node_modules"),
    });
    const gitInit = run(["git", "init", "-q"], target);
    expect(gitInit.code, gitInit.err).toBe(0);
    const gitAdd = run(["git", "add", "."], target);
    expect(gitAdd.code, gitAdd.err).toBe(0);
    const gitCommit = run(
      [
        "git",
        "-c",
        "user.name=Semctx Test",
        "-c",
        "user.email=semctx@example.test",
        "commit",
        "-q",
        "-m",
        "fixture",
      ],
      target,
    );
    expect(gitCommit.code, gitCommit.err).toBe(0);
    const setup = run([semctxBin, "setup", "--root", target, "--json"], installRoot, nodeOnlyEnv);
    expect(setup.code, setup.err).toBe(0);
    const setupReport = JSON.parse(setup.out) as {
      check: { ok: boolean };
      verdict?: string;
      indexHealth?: { coverage?: { status?: string } };
    };
    expect(setupReport.check.ok).toBe(true);
    expect(setupReport.verdict).toBe("SETUP_READY");
    expect(setupReport.indexHealth?.coverage?.status).toMatch(/^(complete|partial)$/);
    const parallelIndex = run([semctxBin, "index", "--root", target, "--workers", "2", "--json"], installRoot, nodeOnlyEnv);
    expect(parallelIndex.code, parallelIndex.err).toBe(0);
    expect(JSON.parse(parallelIndex.out).parallelism).toMatchObject({ requested: 2, used: 2, mode: "parallel" });
  }, 300_000);
});
