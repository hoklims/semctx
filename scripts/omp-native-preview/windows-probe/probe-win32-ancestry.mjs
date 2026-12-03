import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { lstatSync, readFileSync, renameSync } from "node:fs";
import { win32 } from "node:path";

function components(path) {
  const match = /^([a-z]:)\\(.+)$/iu.exec(path);
  if (!match || match[0] !== path) throw new Error("ordinary fixed-drive path required");
  const parts = match[2].split("\\");
  for (const part of parts) {
    if (!part || part.length > 255 || /[^a-zA-Z0-9_. -]/u.test(part) || /[. ]$/u.test(part) ||
        /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])$/iu.test(part.split(".")[0].trimEnd())) {
      throw new Error("ordinary fixed-drive path required");
    }
  }
  return [match[1].toUpperCase(), parts];
}

function measurement(ffi, nt, api) {
  const wide = (text) => Buffer.from(text + "\0", "utf16le");
  const getDrive = (drive) => {
    const target = Buffer.alloc(2048);
    if (api.GetDriveTypeW(ffi.ptr(wide(drive + "\\"))) !== 3 ||
        !api.QueryDosDeviceW(ffi.ptr(wide(drive)), ffi.ptr(target), 1024)) {
      throw new Error("ordinary fixed drive required");
    }
    const device = target.toString("utf16le").split("\0", 1)[0];
    if (!/^\\Device\\HarddiskVolume[0-9]+$/u.test(device)) throw new Error("ordinary fixed volume required");
    return device + "\\";
  };
  const open = (parent, name, directory) => {
    const text = Buffer.from(name, "utf16le");
    const unicode = Buffer.alloc(16);
    unicode.writeUInt16LE(text.length, 0);
    unicode.writeUInt16LE(text.length, 2);
    unicode.writeBigUInt64LE(BigInt(ffi.ptr(text)), 8);
    const attributes = Buffer.alloc(48);
    attributes.writeUInt32LE(attributes.length, 0);
    attributes.writeBigUInt64LE(parent, 8);
    attributes.writeBigUInt64LE(BigInt(ffi.ptr(unicode)), 16);
    attributes.writeUInt32LE(0x40, 24);
    const output = Buffer.alloc(8);
    const ioStatus = Buffer.alloc(16);
    const status = nt.NtCreateFile(
      ffi.ptr(output), 0x00100080 | (directory ? 0x20 : 1), ffi.ptr(attributes), ffi.ptr(ioStatus),
      null, 0, directory ? 3 : 1, 1, 0x00200020 | (directory ? 1 : 0x40), null, 0,
    ) >>> 0;
    assert.equal(unicode.readUInt16LE(), text.length);
    assert.equal(text.toString("utf16le"), name);
    if (status === 0xc0000034) throw new Error(directory ? "missing directory" : "missing leaf");
    if (status === 0xc000050b) throw new Error(directory ? "reparse directory" : "reparse leaf");
    if ((status >>> 31) !== 0) throw new Error(`NtCreateFile status 0x${status.toString(16)}`);
    const handle = output.readBigUInt64LE();
    assert.ok(handle > 0n && handle !== 0xffffffffffffffffn);
    return handle;
  };
  const inspect = (handle, directory) => {
    const attributes = Buffer.alloc(52);
    const identity = Buffer.alloc(24);
    assert.ok(api.GetFileInformationByHandle(handle, ffi.ptr(attributes)), "file attributes unavailable");
    const flags = attributes.readUInt32LE(0);
    if (flags & 0x400) throw new Error(directory ? "reparse directory" : "reparse leaf");
    assert.equal(Boolean(flags & 0x10), directory);
    assert.equal(api.GetFileType(handle), 1);
    if (!directory) assert.equal(attributes.readUInt32LE(40), 1);
    assert.ok(api.GetFileInformationByHandleEx(handle, 18, ffi.ptr(identity), identity.length), "file identity unavailable");
    return { id: identity.toString("hex"),
      size: directory ? 0 : attributes.readUInt32LE(32) * 2 ** 32 + attributes.readUInt32LE(36),
      lastWrite: directory ? null : attributes.readBigUInt64LE(20).toString() };
  };
  const capture = (drive, parts, operation, beforeLeaf = () => {}) => {
    const held = [];
    function hold(parent, name, directory) {
      const handle = open(parent, name, directory);
      held.push(handle);
      return handle;
    }
    try {
      let parent = hold(0n, getDrive(drive), true);
      const identities = [inspect(parent, true).id];
      for (const part of parts.slice(0, -1)) {
        parent = hold(parent, part, true);
        identities.push(inspect(parent, true).id);
      }
      beforeLeaf();
      const leaf = hold(parent, parts.at(-1), false);
      const leafInfo = inspect(leaf, false);
      return operation({ held, leaf, identities, leafInfo });
    } finally {
      const closed = held.reverse().map((handle) => api.CloseHandle(handle));
      assert.ok(closed.every(Boolean), "failed to close a measurement handle");
    }
  };
  const read = ({ leaf, leafInfo }, limit) => {
    if (leafInfo.size > limit) throw new Error("oversized leaf");
    const bytes = Buffer.alloc(leafInfo.size + 1);
    const count = Buffer.alloc(4);
    assert.ok(api.ReadFile(leaf, ffi.ptr(bytes), bytes.length, ffi.ptr(count), null));
    assert.equal(count.readUInt32LE(), leafInfo.size);
    return bytes.subarray(0, leafInfo.size);
  };
  return (path, expected, limit, during = () => {}, compare = path) => {
    const [drive, parts] = components(path);
    const [otherDrive, otherParts] = components(compare);
    return capture(drive, parts, (before) => {
      const bytes = read(before, limit);
      return capture(otherDrive, otherParts, (after) => {
        if (before.identities.join("/") !== after.identities.join("/")) throw new Error("ancestor identity changed");
        assert.deepEqual(after.leafInfo, before.leafInfo);
        assert.deepEqual(read(after, limit), bytes);
        for (const observed of [before, after]) {
          assert.deepEqual(observed.held.slice(0, -1).map((handle) => inspect(handle, true).id), observed.identities);
          assert.deepEqual(inspect(observed.leaf, false), observed.leafInfo);
        }
        const digest = createHash("sha256").update(bytes).digest("hex");
        if (digest !== expected) throw new Error("payload digest mismatch");
        return digest;
      });
    }, during);
  };
}

export default async function observeWin32Ancestry() {
  assert.equal(process.platform, "win32");
  assert.equal(process.arch, "x64");
  const fixture = process.env.SEMCTX_OMP_WIN32_FIXTURE;
  const expected = process.env.SEMCTX_OMP_WIN32_SHA256;
  assert.ok(fixture && expected);
  const ffi = await import("bun:ffi");
  const kernel = ffi.dlopen("kernel32.dll", {
    GetDriveTypeW: { args: ["ptr"], returns: "u32" },
    QueryDosDeviceW: { args: ["ptr", "ptr", "u32"], returns: "u32" },
    GetFileInformationByHandle: { args: ["u64", "ptr"], returns: "i32" },
    GetFileInformationByHandleEx: { args: ["u64", "i32", "ptr", "u32"], returns: "i32" },
    GetFileType: { args: ["u64"], returns: "u32" },
    ReadFile: { args: ["u64", "ptr", "u32", "ptr", "ptr"], returns: "i32" },
    CloseHandle: { args: ["u64"], returns: "i32" },
  });
  const ntdll = ffi.dlopen("ntdll.dll", {
    NtCreateFile: { args: ["ptr", "u32", "ptr", "ptr", "ptr", "u32", "u32", "u32", "u32", "ptr", "u32"], returns: "i32" },
  });
  try {
    const measure = measurement(ffi, ntdll.symbols, kernel.symbols);
    const native = (...parts) => win32.join(fixture, ...parts);
    const file = (directory) => native(directory, "payload");
    const original = native("ordinary");
    const moved = native("renamed");
    const sha256 = measure(file("ordinary"), expected, 1024, () => {
      assert.throws(() => renameSync(original, moved), { code: /^(EACCES|EPERM|EBUSY)$/u });
      assert.ok(lstatSync(original).isDirectory());
    });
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
      ancestryReobserved: true, heldRenameRefused: true, distinctAncestorRefused: true,
      distinctAbsencesObserved: true, liveJunctionRefused: true, danglingJunctionRefused: true,
      liveLeafRefused: true, danglingLeafRefused: true, bounded: true,
    })}`);
  } finally { ntdll.close(); kernel.close(); }
}
