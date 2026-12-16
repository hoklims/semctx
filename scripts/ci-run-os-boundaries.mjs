import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

export function readOsBoundaryTests(root) {
  const source = readFileSync(resolve(root, "tools/gates/src/os_boundaries.rs"), "utf8");
  const tests = [];
  for (const match of source.matchAll(/"([^"]+\.test\.ts)"/g)) {
    tests.push(match[1]);
  }
  if (tests.length === 0) {
    throw new Error("no OS boundary tests found in tools/gates/src/os_boundaries.rs");
  }
  for (const file of tests) {
    if (!existsSync(resolve(root, file))) {
      throw new Error(`missing OS boundary test file: ${file}`);
    }
  }
  return tests;
}

if (process.argv[1]?.endsWith("ci-run-os-boundaries.mjs")) {
  let shard = "";
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === "--shard" && argv[i + 1]) {
      shard = argv[i + 1];
      i += 1;
    } else if (argv[i].startsWith("--shard=")) {
      shard = argv[i].slice("--shard=".length);
    } else {
      throw new Error(`unknown argument: ${argv[i]}`);
    }
  }
  const root = resolve(import.meta.dirname, "..");
  const tests = readOsBoundaryTests(root);
  const args = ["test", "--timeout", "60000"];
  if (shard) {
    args.push(`--shard=${shard}`, "--timings=scripts/ci-test-timings.json");
  }
  args.push(...tests.map((file) => `./${file}`));
  const result = spawnSync("bun", args, { cwd: root, stdio: "inherit" });
  process.exit(result.status ?? 1);
}
