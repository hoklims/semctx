import assert from "node:assert/strict";
import { Readable } from "node:stream";
import { createGunzip } from "node:zlib";

const memberLimit = 64 * 1024 * 1024;
export const monoLimit = 320 * 1024 * 1024;

export async function hybridFiles(bytes: Buffer) {
  const block = 512;
  const header = Buffer.alloc(block);
  const sizes = new Map<string, number>();
  let headerBytes = 0;
  let remaining = 0;
  let decoded = 0;
  let trailer = 0;
  const decodedLimit = monoLimit + 128 * 1024;
  const gunzip = Readable.from([bytes]).pipe(createGunzip());
  try {
    for await (const chunk of gunzip as AsyncIterable<Buffer>) {
      decoded += chunk.length;
      assert(decoded <= decodedLimit, "hybrid tar exceeds its decoded size limit");
      let offset = 0;
      while (offset < chunk.length) {
        if (remaining > 0) {
          const skip = Math.min(remaining, chunk.length - offset);
          remaining -= skip;
          offset += skip;
          continue;
        }
        const take = Math.min(block - headerBytes, chunk.length - offset);
        chunk.copy(header, headerBytes, offset, offset + take);
        offset += take;
        headerBytes += take;
        if (headerBytes !== block) continue;
        headerBytes = 0;
        if (header.every(byte => byte === 0)) {
          trailer++;
          continue;
        }
        assert.equal(trailer, 0, "data after hybrid tar trailer");
        assert.equal(header.subarray(257, 262).toString("ascii"), "ustar", "expected hybrid ustar header");
        assert(header[156] === 0 || header[156] === 48, "hybrid tar member must be a regular file");
        const field = (start: number, length: number) => header.subarray(start, start + length).toString("utf8").split("\0")[0];
        const prefix = field(345, 155);
        const name = (prefix ? prefix + "/" : "") + field(0, 100);
        assert(/^package\/(?:[A-Za-z0-9._-]+\/)*[A-Za-z0-9._-]+$/u.test(name)
          && !name.split("/").some(part => part === "." || part === ".."), "invalid hybrid tar member path");
        assert(!sizes.has(name), "duplicate hybrid tar member: " + name);
        const octal = field(124, 12)?.trim();
        assert(octal && /^[0-7]{1,11}$/u.test(octal), "invalid hybrid tar member size");
        const size = Number.parseInt(octal, 8);
        assert(size <= memberLimit, "hybrid tar member exceeds the size limit: " + name);
        assert(sizes.size < 128, "hybrid tar exceeds the member count limit");
        sizes.set(name, size);
        remaining = Math.ceil(size / block) * block;
      }
    }
  } finally {
    gunzip.destroy();
  }
  assert(headerBytes === 0 && remaining === 0 && trailer >= 2, "truncated hybrid tar");
  assert([...sizes.values()].reduce((sum, size) => sum + size, 0) <= monoLimit,
    "hybrid member bytes exceed the decoded limit");
  const files = await new Bun.Archive(bytes).files();
  assert.deepEqual([...files.keys()].sort(), [...sizes.keys()].sort(), "hybrid tar inventory differs");
  for (const [name, size] of sizes) assert.equal(files.get(name)?.size, size, "hybrid tar decoded length differs: " + name);
  return files;
}
