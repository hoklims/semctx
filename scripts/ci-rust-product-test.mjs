import { execFileSync, spawnSync } from "node:child_process";
import { dirname, relative, resolve } from "node:path";

function gitLsFiles(root) {
  const raw = execFileSync("git", ["ls-files", "-z"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 32 * 1024 * 1024,
  });
  if (raw.length > 0 && !raw.endsWith("\0")) {
    throw new Error("malformed git ls-files output");
  }
  return new Set(raw.split("\0").filter((entry) => entry.length > 0));
}

function hasTrackedAncestorLock(root, manifestPath, tracked) {
  let current = dirname(resolve(root, manifestPath));
  while (current.startsWith(root)) {
    const rel = relative(root, resolve(current, "Cargo.lock")).replaceAll("\\", "/");
    if (tracked.has(rel)) return true;
    const parent = dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return false;
}

function matchesScope(manifest, scope) {
  if (manifest.startsWith("tools/")) return false;
  if (scope === "app") return manifest === "rust/app/Cargo.toml";
  if (scope === "crates") return manifest !== "rust/app/Cargo.toml";
  if (scope === "all") return true;
  throw new Error(`unsupported scope: ${scope}`);
}

export function hasPositiveLibtestSummary(stdout) {
  for (const line of stdout.split(/\r?\n/)) {
    const match = /^test result: ok\. (\d+) passed; 0 failed;/.exec(line);
    if (match && Number(match[1]) > 0) return true;
  }
  return false;
}

export function privateFeatureSuites(scope) {
  const suites = [];
  if (scope === "crates" || scope === "all") {
    suites.push(
      {
        label: "rust/rust-extract/Cargo.toml (semctx-rust-extract --features pinned-wasm)",
        args: [
          "test",
          "--locked",
          "--manifest-path",
          "rust/rust-extract/Cargo.toml",
          "--package",
          "semctx-rust-extract",
          "--features",
          "pinned-wasm",
          "--lib",
          "--test",
          "frozen_input",
          "--test",
          "recorded_extraction",
        ],
      },
      {
        label: "rust/typescript-index/Cargo.toml (semctx-typescript-index --features partial-rust)",
        args: [
          "test",
          "--locked",
          "--manifest-path",
          "rust/typescript-index/Cargo.toml",
          "--features",
          "partial-rust",
          "--lib",
          "--test",
          "preview_protocol",
        ],
      },
    );
  }
  if (scope === "app" || scope === "all") {
    suites.push({
      label: "rust/app/Cargo.toml (semctx --features native-analysis-preview --bin semctx)",
      args: [
        "test",
        "--locked",
        "--manifest-path",
        "rust/app/Cargo.toml",
        "--features",
        "native-analysis-preview",
        "--bin",
        "semctx",
        "--",
        "--test-threads=1",
      ],
    });
  }
  return suites;
}

export function distributionTestSuites(scope, platform = process.platform) {
  if (scope !== "app" && scope !== "all") return [];
  const feature = platform === "win32" ? "distribution-windows" : "distribution-unix";
  return [
    {
      label: `rust/app/Cargo.toml (semctx --features ${feature} --test rust_parity)`,
      args: [
        "test",
        "--locked",
        "--manifest-path",
        "rust/app/Cargo.toml",
        "--features",
        feature,
        "--test",
        "rust_parity",
      ],
    },
  ];
}

function parseArgs(argv) {
  let scope = "all";
  let root = process.cwd();
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg.startsWith("--scope=")) {
      scope = arg.slice("--scope=".length);
    } else if (arg === "--scope" && argv[i + 1]) {
      scope = argv[i + 1];
      i += 1;
    } else if (arg === "--root" && argv[i + 1]) {
      root = argv[i + 1];
      i += 1;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return { scope, root: resolve(root) };
}

if (process.argv[1]?.endsWith("ci-rust-product-test.mjs")) {
  const { scope, root } = parseArgs(process.argv.slice(2));
  const tracked = gitLsFiles(root);
  const manifests = [...tracked]
    .filter((entry) => (entry === "Cargo.toml" || entry.endsWith("/Cargo.toml")) && matchesScope(entry, scope))
    .sort();

  if (manifests.length === 0) {
    throw new Error(`no tracked Cargo manifests matched scope=${scope}`);
  }

  const covered = new Set();
  const workspaces = new Map();

  for (const manifest of manifests) {
    if (covered.has(manifest)) continue;
    if (!hasTrackedAncestorLock(root, manifest, tracked)) {
      throw new Error(`missing tracked Cargo.lock for ${manifest}`);
    }
    const metaOut = execFileSync(
      "cargo",
      ["metadata", "--no-deps", "--locked", "--format-version", "1", "--manifest-path", manifest],
      { cwd: root, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 },
    );
    const meta = JSON.parse(metaOut);
    const wsRoot = resolve(meta.workspace_root);
    const wsManifest = relative(root, resolve(wsRoot, "Cargo.toml")).replaceAll("\\", "/");
    if (!tracked.has(wsManifest) || !hasTrackedAncestorLock(root, wsManifest, tracked)) {
      throw new Error(`workspace manifest or lock is untracked: ${wsManifest}`);
    }
    const memberIds = new Set(meta.workspace_members ?? []);
    const members = [];
    for (const pkg of meta.packages ?? []) {
      const pkgManifest = relative(root, resolve(pkg.manifest_path)).replaceAll("\\", "/");
      covered.add(pkgManifest);
      if (memberIds.has(pkg.id)) {
        members.push(pkg.name);
      }
    }
    members.sort();
    workspaces.set(wsManifest, members);
  }

  let executed = 0;
  for (const [wsManifest, members] of [...workspaces.entries()].sort()) {
    for (const member of members) {
      const started = Date.now();
      process.stderr.write(`[rust-product] START ${wsManifest} (${member})\n`);
      const res = spawnSync(
        "cargo",
        ["test", "--package", member, "--locked", "--manifest-path", wsManifest],
        { cwd: root, encoding: "utf8", maxBuffer: 32 * 1024 * 1024 },
      );
      if (res.stdout) process.stdout.write(res.stdout);
      if (res.stderr) process.stderr.write(res.stderr);
      const elapsed = ((Date.now() - started) / 1000).toFixed(1);
      if (res.status !== 0) {
        process.stderr.write(`[rust-product] FAIL (${elapsed}s) ${wsManifest} (${member})\n`);
        process.exit(res.status ?? 1);
      }
      if (!hasPositiveLibtestSummary(res.stdout ?? "")) {
        process.stderr.write(
          `[rust-product] FAIL (${elapsed}s) ${wsManifest} (${member}): no passing libtest cases observed\n`,
        );
        process.exit(1);
      }
      executed += 1;
      process.stderr.write(`[rust-product] PASS (${elapsed}s) ${wsManifest} (${member})\n`);
    }
  }

  const featureEnv = {
    ...process.env,
    SEMCTX_PINNED_RUST_BUILD_INPUT: resolve(root, "packages/rust-analyzer/vendor"),
  };
  let featureExecuted = 0;
  for (const suite of privateFeatureSuites(scope)) {
    const started = Date.now();
    process.stderr.write(`[rust-product] START ${suite.label}\n`);
    const res = spawnSync("cargo", suite.args, {
      cwd: root,
      env: featureEnv,
      encoding: "utf8",
      maxBuffer: 32 * 1024 * 1024,
    });
    if (res.stdout) process.stdout.write(res.stdout);
    if (res.stderr) process.stderr.write(res.stderr);
    const elapsed = ((Date.now() - started) / 1000).toFixed(1);
    if (res.status !== 0) {
      process.stderr.write(`[rust-product] FAIL (${elapsed}s) ${suite.label}\n`);
      process.exit(res.status ?? 1);
    }
    if (!hasPositiveLibtestSummary(res.stdout ?? "")) {
      process.stderr.write(
        `[rust-product] FAIL (${elapsed}s) ${suite.label}: no passing libtest cases observed\n`,
      );
      process.exit(1);
    }
    featureExecuted += 1;
    process.stderr.write(`[rust-product] PASS (${elapsed}s) ${suite.label}\n`);
  }

  let distributionExecuted = 0;
  for (const suite of distributionTestSuites(scope)) {
    const started = Date.now();
    process.stderr.write(`[rust-product] START ${suite.label}\n`);
    const res = spawnSync("cargo", suite.args, {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 32 * 1024 * 1024,
    });
    if (res.stdout) process.stdout.write(res.stdout);
    if (res.stderr) process.stderr.write(res.stderr);
    const elapsed = ((Date.now() - started) / 1000).toFixed(1);
    if (res.status !== 0) {
      process.stderr.write(`[rust-product] FAIL (${elapsed}s) ${suite.label}\n`);
      process.exit(res.status ?? 1);
    }
    if (!hasPositiveLibtestSummary(res.stdout ?? "")) {
      process.stderr.write(
        `[rust-product] FAIL (${elapsed}s) ${suite.label}: no passing libtest cases observed\n`,
      );
      process.exit(1);
    }
    distributionExecuted += 1;
    process.stderr.write(`[rust-product] PASS (${elapsed}s) ${suite.label}\n`);
  }

  process.stderr.write(
    `[rust-product] COMPLETE scope=${scope} members=${executed} featureSuites=${featureExecuted} distributionSuites=${distributionExecuted}\n`,
  );
}
