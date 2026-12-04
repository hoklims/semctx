import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

export default function observeInstalledEntry() {
  assert.equal(process.platform, "win32");
  assert.equal(process.arch, "x64");
  const source = fileURLToPath(import.meta.url);
  console.error(`SEMCTX_OMP_INSTALLED_ENTRY ${JSON.stringify({
    url: import.meta.url,
    source,
    physicalSource: realpathSync.native(source),
    cacheRoot: fileURLToPath(new URL("../", import.meta.url)),
    physicalCwd: realpathSync.native(resolve(process.cwd())),
  })}`);
}
