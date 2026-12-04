import assert from "node:assert/strict";
import { extractRust, type RustSource } from "../../../packages/rust-analyzer/src/index";

assert.equal(Bun.version, "1.4.3");
const fixture = await Bun.file(new URL("./fixtures/bun-1.4.3-extraction.jsonl", import.meta.url)).text();
for (const line of fixture.trimEnd().split("\n")) {
  const { name, files, expected } = JSON.parse(line) as {
    name: string;
    files: RustSource[];
    expected: unknown;
  };
  let observed;
  try {
    observed = { ok: await extractRust(files) };
  } catch (error) {
    observed = { error: error instanceof Error ? error.message : String(error) };
  }
  assert.equal(JSON.stringify(observed), JSON.stringify(expected), name);
  console.log(name + " exact");
}
