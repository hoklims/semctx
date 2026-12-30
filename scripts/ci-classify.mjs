import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFileSync } from "node:fs";
import { resolve } from "node:path";

const DOC_EXACT_PATHS = new Set([
  "AGENTS.md",
  "CHANGELOG.md",
  "CLAUDE.md",
  "CODE_OF_CONDUCT.md",
  "CONTRIBUTING.md",
  "HANDOFF.md",
  "LICENSE",
  "NOTICE",
  "README.fr.md",
  "README.md",
  "ROADMAP.md",
  "SECURITY.md",
  "SUPPORT.md",
  "WINDOWS-IMPLEMENTATION.md",
  ".github/pull_request_template.md",
]);

const FULL_TRIGGER_EXACT = new Set([
  ".github/workflows/ci.yml",
  "scripts/ci-classify.mjs",
  "scripts/ci-rust-product-test.mjs",
  "scripts/ci-run-os-boundaries.mjs",
  "rust-toolchain.toml",
  "clippy.toml",
  "package.json",
  "bun.lock",
  "bunfig.toml",
  "requirements-quality.txt",
]);

const WINDOWS_PR_TRIGGER_EXACT = new Set([
  ".github/workflows/ci.yml",
  "scripts/ci-classify.mjs",
  "scripts/ci-rust-product-test.mjs",
  "scripts/ci-run-os-boundaries.mjs",
  "rust-toolchain.toml",
  "rust/app/src/anchored_local_read.rs",
  "rust/app/src/cli_control/input_file.rs",
  "rust/app/src/cli_control/bind_scope.rs",
  "rust/app/src/semantic_slice/bind_scope.rs",
  "tools/gates/src/os_boundaries.rs",
  "tools/gates/src/process.rs",
  "scripts/build-cli-package.ts",
  "scripts/build-native-product.ts",
  "scripts/build-plugin-runtime.ts",
  "scripts/install.ps1",
  "scripts/test/cli-launcher-cache.test.ts",
  "scripts/test/direct-installers.test.ts",
  "packages/semantic-engine/src/paths.ts",
  "packages/semantic-engine/test/path-safety.test.ts",
  "packages/app-services/src/bounded-process.ts",
  "packages/app-services/src/git-process.ts",
  "packages/mcp-server/src/repository-root.ts",
  "packages/repository-store/src/workspace.ts",
]);

const WINDOWS_PR_TRIGGER_PREFIXES = [
  "rust/app/src/anchored_local_read/",
  "rust/app/src/cli_control/bind_scope",
  "rust/app/src/index_rust_first",
  "rust/index-write/",
  "rust/rust-extract/",
  "rust/typescript-index/src/sidecar/rust",
  "rust/verification-state/",
  "rust/git-observation/",
  "rust/index-publication/",
  "rust/mcp-root/",
  "examples/sample-rust-repo/",
  "packages/core/src/path",
];

const NATIVE_PREVIEW_TRIGGER_EXACT = new Set([
  "rust/app/src/index_repository/backend.rs",
  "rust/app/tests/mcp_native_preview.rs",
  ".github/workflows/native-analysis-comparison.yml",
]);

const NATIVE_PREVIEW_TRIGGER_PREFIXES = [
  "rust/typescript-index/",
  "rust/app/src/index_repository/verify/native_preview",
  "rust/app/tests/index_repository/verify/native_preview",
];

const BUN_EXACT_PATHS = new Set([
  "compatibility.json",
  "eslint.config.mjs",
  "ruff.toml",
  "tsconfig.base.json",
  "tsconfig.json",
  ".editorconfig",
  ".gitattributes",
  ".gitignore",
]);

const BUN_PREFIXES = [
  "packages/",
  "apps/",
  "plugins/",
  "scripts/",
  "benchmarks/",
  "examples/",
  "site/",
  ".claude-plugin/",
  ".omp-plugin/",
  ".devcontainer/",
  ".github/workflows/",
  ".github/codeql/",
  "tools/windows-public-bundles/",
];

const NATIVE_QUALIFY_EXACT = new Set([
  "scripts/build-native-product.ts",
  "scripts/build-typescript-indexer.ts",
]);

export function isValidPath(path) {
  if (typeof path !== "string" || path.length === 0) return false;
  if (path.includes("\\") || path.includes("\r") || path.includes("\n") || path.includes("\0")) {
    return false;
  }
  return path.split("/").every((segment) => segment.length > 0 && segment !== "." && segment !== "..");
}

export function isDocumentationPath(path) {
  if (!isValidPath(path)) return false;
  if (DOC_EXACT_PATHS.has(path)) return true;
  if (path.startsWith("docs/") && path.endsWith(".md")) return true;
  if (path.startsWith("docs/assets/") && path.endsWith(".svg")) return true;
  return false;
}

export function isWindowsTriggerPath(path) {
  if (!isValidPath(path) || isDocumentationPath(path)) return false;
  if (WINDOWS_PR_TRIGGER_EXACT.has(path)) return true;
  if (WINDOWS_PR_TRIGGER_PREFIXES.some((prefix) => path.startsWith(prefix))) return true;
  if (path.toLowerCase().endsWith(".ps1")) return true;
  return /(?:^|[/._-])windows(?:$|[/._-])/.test(path.toLowerCase());
}

export function isNativePreviewTriggerPath(path) {
  if (!isValidPath(path) || isDocumentationPath(path)) return false;
  if (NATIVE_PREVIEW_TRIGGER_EXACT.has(path)) return true;
  return NATIVE_PREVIEW_TRIGGER_PREFIXES.some((prefix) => path.startsWith(prefix));
}

function buildBunMatrix(includeWindows) {
  const include = [];
  for (let i = 1; i <= 6; i += 1) {
    include.push({ os: "ubuntu-latest", mode: "full", shard: `${i}/6` });
  }
  if (includeWindows) {
    for (let i = 1; i <= 3; i += 1) {
      include.push({ os: "windows-latest", mode: "os-boundary", shard: `${i}/3` });
    }
  }
  return { include };
}

export function classifyChanges({ event, paths }) {
  const isFullEvent = event === "push" || event === "workflow_dispatch";
  const list = Array.isArray(paths) ? paths : [];

  const fullResult = (reason, includeWindows, runNativePreview = false) => {
    const osMatrix = includeWindows ? ["ubuntu-latest", "windows-latest"] : ["ubuntu-latest"];
    return {
      mode: "full",
      reason,
      run_rust_product: true,
      run_native_qualify: true,
      run_bun: true,
      run_tools_core: true,
      run_tools_r0: true,
      run_tools_ts7: true,
      run_native_preview: runNativePreview,
      os_matrix: osMatrix,
      bun_matrix: buildBunMatrix(includeWindows),
    };
  };

  if (isFullEvent) {
    return fullResult(`full cross-OS verification for ${event}`, true, false);
  }

  if (list.length === 0) {
    return fullResult("empty or unavailable diff (fail-closed)", false, false);
  }

  if (list.some((p) => !isValidPath(p))) {
    return fullResult("invalid changed path (fail-closed)", false, false);
  }

  if (list.every((p) => isDocumentationPath(p))) {
    return {
      mode: "docs",
      reason: "documentation-only change",
      run_rust_product: false,
      run_native_qualify: false,
      run_bun: false,
      run_tools_core: false,
      run_tools_r0: false,
      run_tools_ts7: false,
      run_native_preview: false,
      os_matrix: ["ubuntu-latest"],
      bun_matrix: buildBunMatrix(false),
    };
  }

  const includeWindows = list.some((p) => isWindowsTriggerPath(p));
  const runNativePreview = list.some((p) => isNativePreviewTriggerPath(p));
  if (list.some((p) => FULL_TRIGGER_EXACT.has(p))) {
    return fullResult(
      "CI, toolchain, or root dependency manifest changed",
      includeWindows,
      runNativePreview,
    );
  }

  let runRustProduct = false;
  let runNativeQualify = false;
  let runBun = false;
  let runToolsCore = false;
  let runToolsR0 = false;
  let runToolsTs7 = false;

  for (const path of list) {
    if (isDocumentationPath(path)) continue;

    if (path.toLowerCase().endsWith(".ps1")) {
      runBun = true;
    }

    if (path.startsWith("rust/assets/")) {
      runRustProduct = true;
      runNativeQualify = true;
      runBun = true;
      continue;
    }

    if (path.startsWith("examples/sample-rust-repo/")) {
      runRustProduct = true;
      runNativeQualify = true;
      runBun = true;
      continue;
    }

    if (path.startsWith("rust/")) {
      runRustProduct = true;
      runNativeQualify = true;
      continue;
    }

    if (path.startsWith("tools/gates/")) {
      runToolsCore = true;
      continue;
    }

    if (path.startsWith("tools/qualification/")) {
      runToolsCore = true;
      runNativeQualify = true;
      continue;
    }

    if (path.startsWith("tools/rust-ts-r0/")) {
      runToolsR0 = true;
      continue;
    }

    if (
      path.startsWith("tools/rust-ts-r0-ts7-experimental/")
      || path.startsWith("tools/t00-ts7-oracle-")
    ) {
      runToolsTs7 = true;
      continue;
    }

    if (path.startsWith("packages/") || path.startsWith("apps/")) {
      runBun = true;
      runNativeQualify = true;
      continue;
    }

    if (NATIVE_QUALIFY_EXACT.has(path)) {
      runBun = true;
      runNativeQualify = true;
      continue;
    }

    if (BUN_EXACT_PATHS.has(path) || BUN_PREFIXES.some((prefix) => path.startsWith(prefix))) {
      runBun = true;
      continue;
    }

    return fullResult(
      `unclassified path requires full fallback: ${path}`,
      includeWindows,
      runNativePreview,
    );
  }

  return {
    mode: "scoped",
    reason: includeWindows ? "change-scoped cross-OS verification" : "change-scoped verification",
    run_rust_product: runRustProduct,
    run_native_qualify: runNativeQualify,
    run_bun: runBun,
    run_tools_core: runToolsCore,
    run_tools_r0: runToolsR0,
    run_tools_ts7: runToolsTs7,
    run_native_preview: runNativePreview,
    os_matrix: includeWindows ? ["ubuntu-latest", "windows-latest"] : ["ubuntu-latest"],
    bun_matrix: buildBunMatrix(includeWindows && runBun),
  };
}

function git(root, args) {
  return execFileSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
}

function resolveChangedPaths(root, event, base, head) {
  if (event === "push" || event === "workflow_dispatch") return [];
  if (!base || /^0+$/.test(base)) return [];
  const raw = git(root, ["diff", "--name-only", "--no-renames", "--no-ext-diff", "-z", `${base}...${head}`]);
  if (raw.length === 0) return [];
  if (!raw.endsWith("\0")) {
    throw new Error("malformed git diff path list");
  }
  return raw.split("\0").filter((entry) => entry.length > 0);
}

function computePlanId(root, base, head) {
  const resolvedHead = git(root, ["rev-parse", "--verify", `${head}^{commit}`]).trim();
  const tree = git(root, ["rev-parse", "--verify", `${resolvedHead}^{tree}`]).trim();
  return createHash("sha256")
    .update(`${base || "none"}:${resolvedHead}:${tree}`)
    .digest("hex");
}

function parseArgs(argv) {
  const options = {
    root: process.cwd(),
    event: process.env.GITHUB_EVENT_NAME ?? "pull_request",
    base: process.env.SEMCTX_VERIFY_BASE ?? "",
    head: process.env.SEMCTX_VERIFY_HEAD ?? "HEAD",
    githubOutput: process.env.GITHUB_OUTPUT ?? "",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const value = argv[i + 1];
    if (flag === "--root" && value) { options.root = value; i += 1; }
    else if (flag === "--event" && value) { options.event = value; i += 1; }
    else if (flag === "--base" && value !== undefined) { options.base = value; i += 1; }
    else if (flag === "--head" && value) { options.head = value; i += 1; }
    else if (flag === "--github-output" && value) { options.githubOutput = value; i += 1; }
    else { throw new Error(`unknown or incomplete flag: ${flag}`); }
  }
  return options;
}

if (import.meta.url === `file://${process.argv[1]}` || process.argv[1]?.endsWith("ci-classify.mjs")) {
  const opts = parseArgs(process.argv.slice(2));
  const root = resolve(opts.root);
  const paths = resolveChangedPaths(root, opts.event, opts.base, opts.head);
  const planId = computePlanId(root, opts.base, opts.head);
  const decision = classifyChanges({ event: opts.event, paths });

  const outputs = {
    mode: decision.mode,
    reason: decision.reason,
    plan_id: planId,
    run_rust_product: String(decision.run_rust_product),
    run_native_qualify: String(decision.run_native_qualify),
    run_bun: String(decision.run_bun),
    run_tools_core: String(decision.run_tools_core),
    run_tools_r0: String(decision.run_tools_r0),
    run_tools_ts7: String(decision.run_tools_ts7),
    run_native_preview: String(decision.run_native_preview),
    os_matrix: JSON.stringify(decision.os_matrix),
    bun_matrix: JSON.stringify(decision.bun_matrix),
  };

  if (opts.githubOutput) {
    const lines = Object.entries(outputs).map(([key, value]) => `${key}=${value}\n`).join("");
    appendFileSync(opts.githubOutput, lines, "utf8");
  }

  process.stdout.write(`${JSON.stringify({ ...outputs, changed_count: paths.length }, null, 2)}\n`);
}
