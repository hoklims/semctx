import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const EXECUTABLE = `semctx-typescript-indexer${process.platform === "win32" ? ".exe" : ""}`;
const PORTABLE_COMPILED_PRELUDE =
  'var __dirname=require("node:path").join(require("node:path").dirname(require("node:fs").realpathSync(process.execPath)),"typescript-lib"),__filename=require("node:path").join(__dirname,"typescript.js");';

export interface TypeScriptIndexerArtifacts {
  readonly executablePath: string;
  readonly libDir: string;
  readonly libFiles: readonly string[];
  readonly rustParserDir: string;
}

function rewriteTypeScriptPrelude(
  source: string,
  bundledPrelude: string,
  escapedRoot: string,
  label: string,
): string {
  const occurrences = source.split(bundledPrelude).length - 1;
  if (occurrences !== 1) {
    throw new Error(
      `expected exactly one bundled TypeScript path prelude in ${label}, found ${occurrences}`,
    );
  }
  const portable = source
    .replace(bundledPrelude, PORTABLE_COMPILED_PRELUDE)
    .replace(/[ \t]+(?=\r?\n)/g, "");
  if (portable.includes(escapedRoot)) {
    throw new Error(`${label} still contains build checkout path`);
  }
  return portable;
}

export async function buildTypeScriptIndexer(
  repoRoot: string,
  outDir: string,
): Promise<TypeScriptIndexerArtifacts> {
  const root = resolve(repoRoot);
  const destination = resolve(outDir);
  const typescriptEntrypoint = Bun.resolveSync("typescript", root);
  const typescriptLibSource = dirname(typescriptEntrypoint);
  const typescriptLibs = readdirSync(typescriptLibSource)
    .filter((name) => name.startsWith("lib") && name.endsWith(".d.ts"))
    .sort();
  if (typescriptLibs.length === 0) {
    throw new Error(`no TypeScript declaration libraries found in ${typescriptLibSource}`);
  }
  const bundledPrelude = `var __dirname=${JSON.stringify(typescriptLibSource)},__filename=${JSON.stringify(typescriptEntrypoint)};`;
  const escapedRoot = JSON.stringify(root).slice(1, -1);

  const staging = mkdtempSync(join(tmpdir(), "semctx-ts-indexer-build-"));
  try {
    for (const [entrypoint, fileName] of [
      [resolve(root, "packages/app-services/src/native-analysis.ts"), "native-analysis.js"],
      [resolve(root, "packages/ts-analyzer/src/index-worker.ts"), "semctx-index-worker.js"],
    ] as const) {
      const built = await Bun.build({
        entrypoints: [entrypoint],
        root,
        target: "bun",
        format: "esm",
        minify: true,
        packages: "bundle",
      });
      if (!built.success || built.outputs.length !== 1) {
        const message = built.logs.map((entry) => entry.message).join("\n");
        throw new Error(`failed to bundle ${fileName}: ${message}`);
      }
      const raw = await built.outputs[0]!.text();
      const portable = rewriteTypeScriptPrelude(raw, bundledPrelude, escapedRoot, fileName);
      writeFileSync(resolve(staging, fileName), portable);
    }

    mkdirSync(destination, { recursive: true });
    const executablePath = resolve(destination, EXECUTABLE);
    const compile = Bun.spawnSync(
      [
        process.execPath,
        "build",
        "--compile",
        "--no-compile-autoload-bunfig",
        "--no-compile-autoload-dotenv",
        resolve(staging, "native-analysis.js"),
        resolve(staging, "semctx-index-worker.js"),
        "--outfile",
        executablePath,
      ],
      { cwd: staging, stdout: "pipe", stderr: "pipe" },
    );
    if (compile.exitCode !== 0 || !existsSync(executablePath)) {
      throw new Error(
        `failed to compile ${EXECUTABLE}: ${new TextDecoder().decode(compile.stderr)}`,
      );
    }
    if (process.platform !== "win32") {
      chmodSync(executablePath, 0o755);
    }

    const libDir = resolve(destination, "typescript-lib");
    rmSync(libDir, { recursive: true, force: true });
    mkdirSync(libDir, { recursive: true });
    for (const lib of typescriptLibs) {
      copyFileSync(resolve(typescriptLibSource, lib), resolve(libDir, lib));
    }

    const rustParserDir = resolve(destination, "rust-parser");
    rmSync(rustParserDir, { recursive: true, force: true });
    mkdirSync(rustParserDir, { recursive: true });
    const webTreeSitterWasm = Bun.resolveSync(
      "web-tree-sitter/web-tree-sitter.wasm",
      resolve(root, "packages/rust-analyzer"),
    );
    const rustGrammarWasm = resolve(root, "packages/rust-analyzer/vendor/tree-sitter-rust.wasm");
    copyFileSync(webTreeSitterWasm, resolve(rustParserDir, "web-tree-sitter.wasm"));
    copyFileSync(rustGrammarWasm, resolve(rustParserDir, "tree-sitter-rust.wasm"));

    return { executablePath, libDir, libFiles: typescriptLibs, rustParserDir };
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  const [outDir, ...extra] = process.argv.slice(2);
  if (!outDir || extra.length > 0) {
    process.stderr.write("usage: bun scripts/build-typescript-indexer.ts <output-dir>\n");
    process.exit(2);
  }
  const repoRoot = resolve(import.meta.dir, "..");
  const built = await buildTypeScriptIndexer(repoRoot, outDir);
  process.stdout.write(`${JSON.stringify(built)}\n`);
}
