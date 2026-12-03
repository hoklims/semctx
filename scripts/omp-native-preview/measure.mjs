import { createHash } from "node:crypto";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, realpathSync } from "node:fs";

export function measuredFile(path, expected, limit) {
  if (typeof constants.O_NOFOLLOW !== "number" || realpathSync(path) !== path) {
    throw new Error(`native payload is linked: ${path}`);
  }
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size > limit) throw new Error(`invalid native payload: ${path}`);
    const bytes = Buffer.alloc(stat.size + 1);
    let offset = 0;
    while (offset < bytes.length) {
      const n = readSync(fd, bytes, offset, bytes.length - offset, null);
      if (n === 0) break;
      offset += n;
    }
    const current = lstatSync(path);
    if (offset !== stat.size || !current.isFile() || current.ino !== stat.ino || current.dev !== stat.dev ||
        current.size !== stat.size || current.mtimeMs !== stat.mtimeMs || current.ctimeMs !== stat.ctimeMs ||
        createHash("sha256").update(bytes.subarray(0, offset)).digest("hex") !== expected) {
      throw new Error(`native payload digest or identity mismatch: ${path}`);
    }
    return bytes.subarray(0, offset);
  } finally {
    closeSync(fd);
  }
}
