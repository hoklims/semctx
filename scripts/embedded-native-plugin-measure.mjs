import { createHash } from "node:crypto";
import { closeSync, fstatSync, lstatSync, openSync, readFileSync, readSync, realpathSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
const dist = realpathSync(dirname(fileURLToPath(import.meta.url)));
export const embeddedPluginRoot = dirname(dist);

export function measureEmbeddedPluginExecutable() {
  const target = process.platform + "-" + process.arch;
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
  const invalid = (reason) => new Error(`invalid native plugin payload for ${target}: ${reason}`);
  const before = lstatSync(binary, { bigint: true });
  if (!before.isFile()) throw invalid("not an ordinary file");
  if (before.size < 1n || before.size > 64n * 1024n * 1024n) throw invalid("file size outside the measurement bounds");
  const physical = realpathSync(binary);
  if (physical !== binary) {
    throw invalid(`physical path differs (case-only equivalent: ${physical.toLowerCase() === binary.toLowerCase()})`);
  }
  const fd = openSync(binary, "r");
  try {
    const opened = fstatSync(fd, { bigint: true });
    if (!opened.isFile()) throw invalid("opened handle is not an ordinary file");
    if (opened.ino !== before.ino || opened.dev !== before.dev) {
      const windowsVolume = process.platform === "win32"
        ? `, low-32 volume serial matches: ${BigInt.asUintN(32, opened.dev) === BigInt.asUintN(32, before.dev)}`
        : "";
      throw invalid(`opened handle identity differs (inode matches: ${opened.ino === before.ino}, device matches: ${opened.dev === before.dev}${windowsVolume})`);
    }
    if (opened.size !== before.size) throw invalid("opened handle size differs");
    const size = Number(before.size);
    const bytes = Buffer.alloc(size + 1);
    let offset = 0;
    while (offset < bytes.length) {
      const count = readSync(fd, bytes, offset, bytes.length - offset, null);
      if (count === 0) break;
      offset += count;
    }
    if (offset !== size) throw invalid("read length differs from the measured size");
    if (createHash("sha256").update(bytes.subarray(0, offset)).digest("hex") !== sha256) {
      throw invalid("payload digest differs");
    }
  } finally {
    closeSync(fd);
  }
  return binary;
}
