import assert from "node:assert/strict";
import { lstatSync, readFileSync, renameSync } from "node:fs";
import { win32 } from "node:path";
import { openWindowsMeasurement } from "../measure-win32.mjs";

export default async function observeWin32Ancestry() {
  assert.equal(process.platform, "win32");
  assert.equal(process.arch, "x64");
  const fixture = process.env.SEMCTX_OMP_WIN32_FIXTURE;
  const expected = process.env.SEMCTX_OMP_WIN32_SHA256;
  assert.ok(fixture && expected);
  const { measure, measurePayload, sameRegistryAliasDirectory, close } = await openWindowsMeasurement();
  try {
    const native = (...parts) => win32.join(fixture, ...parts);
    const file = (directory) => native(directory, "payload");
    const original = native("ordinary");
    const moved = native("renamed");
    assert.equal(sameRegistryAliasDirectory(original, native("alternate")), false);
    assert.equal(sameRegistryAliasDirectory(original, native("OTHER~1")), false);
    assert.throws(() => sameRegistryAliasDirectory(original, native("GONE~1")), /^Error: missing directory$/u);
    assert.throws(() => sameRegistryAliasDirectory(original, native("LINKED~1")), /^Error: reparse directory$/u);
    assert.throws(() => sameRegistryAliasDirectory(original, native("OTHER~1:stream")), /^Error: ordinary fixed-drive path required$/u);
    assert.throws(() => measure(file("OTHER~1"), expected, 1024), /^Error: ordinary fixed-drive path required$/u);
    const { digest: sha256 } = measure(file("ordinary"), expected, 1024, () => {
      assert.throws(() => renameSync(original, moved), { code: /^(EACCES|EPERM|EBUSY)$/u });
      assert.ok(lstatSync(original).isDirectory());
    });
    const cacheRoot = native("native", "win32-x64");
    for (const kind of ["mcp", "cli", "skill"]) {
      const observed = measurePayload(cacheRoot, kind, expected);
      assert.equal(observed.digest, expected);
      assert.deepEqual(observed.bytes, readFileSync(file("ordinary")));
    }
    assert.throws(() => measurePayload(cacheRoot, "cli", "0".repeat(64)), /^Error: payload digest mismatch$/u);
    assert.throws(() => measurePayload(cacheRoot, "other", expected), /^Error: invalid Windows payload measurement input$/u);
    assert.throws(() => measurePayload(native("ordinary"), "cli", expected), /^Error: expected bounded Windows native cache root$/u);
    renameSync(original, moved);
    renameSync(moved, original);
    assert.throws(() => measure(file("ordinary"), expected, 1024, undefined, file("alternate")),
      /^Error: ancestor identity changed$/u);
    assert.throws(() => measure(file("missing"), expected, 1024), /^Error: missing directory$/u);
    assert.throws(() => measure(native("ordinary", "missing"), expected, 1024), /^Error: missing leaf$/u);
    for (const leaf of ["junction-live", "junction-dangling"]) {
      assert.throws(() => measure(file(leaf), expected, 1024), /^Error: reparse directory$/u);
    }
    for (const leaf of ["live", "dangling"]) {
      assert.throws(() => measure(native("ordinary", leaf), expected, 1024), /^Error: reparse leaf$/u);
    }
    assert.throws(() => measure(file("ordinary"), expected, 0), /^Error: oversized leaf$/u);
    assert.throws(() => measure(file("ordinary"), "0".repeat(64), 1024), /^Error: payload digest mismatch$/u);
    assert.deepEqual(readFileSync(file("ordinary")), readFileSync(file("alternate")));
    console.error(`SEMCTX_OMP_WIN32_MEASURE ${JSON.stringify({
      arch: process.arch, bunEmbedded: process.versions.bun, sha256,
      cachePayloadsMeasured: true, ancestryReobserved: true, heldRenameRefused: true, distinctAncestorRefused: true,
      distinctAbsencesObserved: true, liveJunctionRefused: true, danglingJunctionRefused: true,
      liveLeafRefused: true, danglingLeafRefused: true, bounded: true,
    })}`);
  } finally { close(); }
}
