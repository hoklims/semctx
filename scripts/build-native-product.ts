import {
  chmodSync,
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { resolve } from "node:path";
import { buildTypeScriptIndexer } from "./build-typescript-indexer";

const EXE = process.platform === "win32" ? ".exe" : "";

export interface NativeProductArtifacts {
  readonly outputDir: string;
  readonly binDir: string;
  readonly cliPath: string;
  readonly mcpPath: string;
  readonly typescriptIndexerPath: string;
  readonly typescriptLibDir: string;
  readonly manifestPath: string | null;
}

export interface BuildNativeProductOptions {
  readonly planPath?: string;
}

function copyExecutable(source: string, destination: string): void {
  if (!existsSync(source)) {
    throw new Error(`missing compiled Rust binary at ${source}`);
  }
  copyFileSync(source, destination);
  if (process.platform !== "win32") {
    chmodSync(destination, 0o755);
  }
}

function readPlanId(planPath: string): string {
  const parsed = JSON.parse(readFileSync(planPath, "utf8")) as { plan_id?: unknown };
  if (typeof parsed.plan_id !== "string" || !/^[0-9a-f]{64}$/.test(parsed.plan_id)) {
    throw new Error(`invalid gate plan identity in ${planPath}`);
  }
  return parsed.plan_id;
}

export async function buildNativeProduct(
  repoRoot: string,
  outDir: string,
  options: BuildNativeProductOptions = {},
): Promise<NativeProductArtifacts> {
  const root = resolve(repoRoot);
  const destination = resolve(outDir);
  const binDir = resolve(destination, "bin");

  const mcpFeatures = process.platform === "win32" ? "distribution-windows" : "distribution-unix";
  const cargo = Bun.spawnSync(
    [
      "cargo",
      "build",
      "--manifest-path",
      resolve(root, "rust/app/Cargo.toml"),
      "--locked",
      "--release",
      "--features",
      mcpFeatures,
      "--bin",
      "semctx",
    ],
    { cwd: root, stdout: "pipe", stderr: "pipe" },
  );
  if (cargo.exitCode !== 0) {
    throw new Error(
      `cargo build --release failed (${cargo.exitCode}): ${new TextDecoder().decode(cargo.stderr)}`,
    );
  }

  rmSync(binDir, { recursive: true, force: true });
  mkdirSync(binDir, { recursive: true });

  const targetRoot = process.env.CARGO_TARGET_DIR
    ? resolve(root, process.env.CARGO_TARGET_DIR)
    : resolve(root, "rust/app/target");
  const cargoDir = resolve(targetRoot, "release");
  const compiledCli = resolve(cargoDir, `semctx${EXE}`);
  const cliPath = resolve(binDir, `semctx${EXE}`);
  const mcpPath = resolve(binDir, `semctx-mcp${EXE}`);
  copyExecutable(compiledCli, cliPath);
  copyExecutable(compiledCli, mcpPath);

  const indexer = await buildTypeScriptIndexer(root, binDir);
  const cargoIndexer = resolve(cargoDir, `semctx-typescript-indexer${EXE}`);
  copyFileSync(indexer.executablePath, cargoIndexer);
  if (process.platform !== "win32") chmodSync(cargoIndexer, 0o755);
  rmSync(resolve(cargoDir, "typescript-lib"), { recursive: true, force: true });
  cpSync(indexer.libDir, resolve(cargoDir, "typescript-lib"), { recursive: true });
  rmSync(resolve(cargoDir, "rust-parser"), { recursive: true, force: true });
  cpSync(indexer.rustParserDir, resolve(cargoDir, "rust-parser"), { recursive: true });

  let manifestPath: string | null = null;
  if (options.planPath !== undefined) {
    const planId = readPlanId(resolve(options.planPath));
    manifestPath = resolve(destination, "artifact-manifest.json");
    writeFileSync(
      manifestPath,
      `${JSON.stringify({
        schema_version: 1,
        plan_id: planId,
        cli: `bin/semctx${EXE}`,
        mcp: `bin/semctx-mcp${EXE}`,
      })}\n`,
    );
  }

  return {
    outputDir: destination,
    binDir,
    cliPath,
    mcpPath,
    typescriptIndexerPath: indexer.executablePath,
    typescriptLibDir: indexer.libDir,
    manifestPath,
  };
}

function parseCliArgs(argv: readonly string[]): { outDir: string; planPath?: string } {
  const [outDir, ...rest] = argv;
  if (!outDir || outDir.startsWith("-")) {
    throw new Error("usage: bun scripts/build-native-product.ts <output-dir> [--plan <gate-plan.json>]");
  }
  let planPath: string | undefined;
  for (let index = 0; index < rest.length; index++) {
    const flag = rest[index];
    if (flag === "--plan") {
      const value = rest[index + 1];
      if (!value) {
        throw new Error("--plan requires a path");
      }
      planPath = value;
      index += 1;
      continue;
    }
    throw new Error(`unknown flag: ${flag}`);
  }
  return planPath === undefined ? { outDir } : { outDir, planPath };
}

if (import.meta.main) {
  const args = parseCliArgs(process.argv.slice(2));
  const repoRoot = resolve(import.meta.dir, "..");
  const built = await buildNativeProduct(repoRoot, args.outDir, args);
  process.stdout.write(`${JSON.stringify(built)}\n`);
}
