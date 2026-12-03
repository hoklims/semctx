import { createHash } from "node:crypto";
import { closeSync, fstatSync, lstatSync, openSync, readFileSync, readSync, realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { launchEmbeddedMcp } from "./launch.mjs";

const dist = realpathSync(dirname(fileURLToPath(import.meta.url)));

const target = process.platform + "-" + process.arch;
try {
  if (process.argv.length !== 2) throw new Error("unexpected arguments at the plugin MCP entry");
  if (process.platform === "linux" && !process.report.getReport().header.glibcVersionRuntime) {
    throw new Error("GNU libc is required for the Linux plugin payload");
  }
  const payloads = join(dist, "native-payloads.json");
  const metadata = lstatSync(payloads);
  if (!metadata.isFile() || metadata.size < 1 || metadata.size > 4096) throw new Error("invalid native plugin metadata");
  const targets = JSON.parse(readFileSync(payloads, "utf8"));
  if (!Object.hasOwn(targets, target)) throw new Error("unsupported native plugin target " + target);
  const { path, sha256 } = targets[target];
  const expectedPath = "native/" + target + "/" + (process.platform === "win32" ? "semctx.exe" : "semctx");
  if (path !== expectedPath || !/^[a-f0-9]{64}$/u.test(sha256)) throw new Error("invalid native plugin target metadata");
  const binary = join(dist, expectedPath);
  const invalid = "invalid native plugin payload for " + target;
  const before = lstatSync(binary);
  if (!before.isFile() || before.size < 1 || before.size > 64 * 1024 * 1024 || realpathSync(binary) !== binary) {
    throw new Error(invalid);
  }
  const fd = openSync(binary, "r");
  try {
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.ino !== before.ino || opened.dev !== before.dev || opened.size !== before.size) {
      throw new Error(invalid);
    }
    const bytes = Buffer.alloc(before.size + 1);
    let offset = 0;
    while (offset < bytes.length) {
      const count = readSync(fd, bytes, offset, bytes.length - offset, null);
      if (count === 0) break;
      offset += count;
    }
    if (offset !== before.size || createHash("sha256").update(bytes.subarray(0, offset)).digest("hex") !== sha256) {
      throw new Error(invalid);
    }
  } finally {
    closeSync(fd);
  }
  process.chdir(dirname(dist));
  launchEmbeddedMcp();
} catch (error) {
  process.stderr.write("semctx: " + error.message + "\n");
  process.exitCode = 1;
}
