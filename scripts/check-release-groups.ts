import { deepStrictEqual, match } from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

const groups = ["bun-1", "bun-2", "bun-3", "bun-4", "rust-tools", "rust-product"];

/** Accept only the six artifacts of this run, before any platform build. */
export function checkReleaseGroups(directory: string, sha: string): void {
  match(sha, /^[0-9a-f]{40}$/);
  const names = groups.map(group => "release-source-" + group);
  deepStrictEqual(readdirSync(directory).sort(), [...names].sort());
  for (const [index, group] of groups.entries()) {
    const folder = join(directory, "release-source-" + group);
    deepStrictEqual(readdirSync(folder), ["source.json"]);
    const record = JSON.parse(readFileSync(join(folder, "source.json"), "utf8")) as unknown;
    deepStrictEqual(record, { schema: 1, sha, group, index, total: groups.length, status: "passed" });
  }
}

if (import.meta.main) {
  const [, , directory, sha] = process.argv;
  if (!directory || !sha || process.argv.length !== 4) throw new Error("expected receipt directory and tag SHA");
  checkReleaseGroups(directory, sha);
  console.log("Verified six source groups on " + sha);
}
