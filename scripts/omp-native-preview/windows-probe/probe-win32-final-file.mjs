import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { join } from "node:path";

function measuredLeaf(ffi, api, path, limit) {
  function open() {
    const wide = Buffer.from(path + "\0", "utf16le");
    const handle = BigInt(api.CreateFileW(ffi.ptr(wide), 0x80000000, 1, null, 3, 0x00200000, 0n));
    if (handle === -1n) throw new Error(`CreateFileW failed: ${api.GetLastError()}`);
    return handle;
  }

  function identify(handle) {
    const metadata = Buffer.alloc(52);
    if (!api.GetFileInformationByHandle(handle, ffi.ptr(metadata))) {
      throw new Error(`GetFileInformationByHandle failed: ${api.GetLastError()}`);
    }
    const attributes = metadata.readUInt32LE(0);
    if ((attributes & 0x400) !== 0) throw new Error("reparse leaf");
    if ((attributes & 0x10) !== 0 || api.GetFileType(handle) !== 1 || metadata.readUInt32LE(40) !== 1) {
      throw new Error("nonordinary leaf");
    }
    const size = metadata.readUInt32LE(32) * 2 ** 32 + metadata.readUInt32LE(36);
    if (size > limit) throw new Error("oversized leaf");
    return { size, identity: metadata.subarray(20, 52).toString("hex") };
  }

  function read(handle, size) {
    const bytes = Buffer.alloc(size + 1);
    const count = Buffer.alloc(4);
    if (!api.ReadFile(handle, ffi.ptr(bytes), bytes.length, ffi.ptr(count), null)) {
      throw new Error(`ReadFile failed: ${api.GetLastError()}`);
    }
    assert.equal(count.readUInt32LE(), size, "bytes changed during read");
    return bytes.subarray(0, size);
  }

  const held = open();
  try {
    const before = identify(held);
    const bytes = read(held, before.size);
    const named = open();
    try {
      assert.deepEqual(identify(named), before);
      assert.deepEqual(read(named, before.size), bytes);
      assert.deepEqual(identify(held), before);
      assert.deepEqual(identify(named), before);
    } finally { assert.notEqual(api.CloseHandle(named), 0); }
    return { sha256: createHash("sha256").update(bytes).digest("hex"), identity: before.identity };
  } finally { assert.notEqual(api.CloseHandle(held), 0); }
}

export default async function observeWin32Leaf() {
  assert.equal(process.platform, "win32");
  assert.equal(process.arch, "x64");
  const fixture = process.env.SEMCTX_OMP_WIN32_FIXTURE;
  assert.ok(fixture);
  const ffi = await import("bun:ffi");
  const { symbols, close } = ffi.dlopen("kernel32.dll", {
    CreateFileW: { args: ["ptr", "u32", "u32", "ptr", "u32", "u32", "i64"], returns: "i64" },
    GetLastError: { args: [], returns: "u32" },
    GetFileInformationByHandle: { args: ["i64", "ptr"], returns: "i32" },
    GetFileType: { args: ["i64"], returns: "u32" },
    ReadFile: { args: ["i64", "ptr", "u32", "ptr", "ptr"], returns: "i32" },
    CloseHandle: { args: ["i64"], returns: "i32" },
  });
  try {
    const result = measuredLeaf(ffi, symbols, join(fixture, "ordinary"), 1024);
    const sameBytes = measuredLeaf(ffi, symbols, join(fixture, "equal"), 1024);
    assert.equal(result.sha256, process.env.SEMCTX_OMP_WIN32_SHA256);
    assert.equal(sameBytes.sha256, result.sha256);
    assert.notEqual(sameBytes.identity, result.identity);
    for (const leaf of ["live", "dangling"]) {
      assert.throws(() => measuredLeaf(ffi, symbols, join(fixture, leaf), 1024), /^Error: reparse leaf$/);
    }
    assert.throws(() => measuredLeaf(ffi, symbols, join(fixture, "ordinary"), 0), /^Error: oversized leaf$/);
    console.error(`SEMCTX_OMP_WIN32_MEASURE ${JSON.stringify({
      arch: process.arch, bunEmbedded: process.versions.bun, ...result,
      distinctEqualBytesIdentity: true, liveLeafRefused: true, danglingLeafRefused: true, bounded: true,
    })}`);
  } finally { close(); }
}
