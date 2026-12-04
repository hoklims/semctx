import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { win32 } from "node:path";

const payloads = Object.freeze({
  cli: ["skills", "semctx-control", "scripts", "semctx.exe"],
  mcp: ["semctx-mcp.exe"],
  skill: ["skills", "semctx-control", "SKILL.md"],
});

const shortRegistryComponent = /^[A-Za-z0-9_]{1,6}~[1-9][0-9]{0,5}(?:\.[A-Za-z0-9_]{1,3})?$/u;

function components(path, { registryAlias = false } = {}) {
  const match = /^([a-z]:)\\(.+)$/iu.exec(path);
  if (!match || match[0] !== path) throw new Error("ordinary fixed-drive path required");
  const parts = match[2].split("\\");
  for (const part of parts) {
    if (registryAlias && part.split(".", 1)[0].length <= 8 && shortRegistryComponent.exec(part)?.[0] === part) continue;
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
  const capture = (drive, parts, operation, { beforeLeaf = () => {}, leafDirectory = false } = {}) => {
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
      const leaf = hold(parent, parts.at(-1), leafDirectory);
      const leafInfo = inspect(leaf, leafDirectory);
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
  const measure = (path, expected, limit, during = () => {}, compare = path) => {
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
        return { digest, bytes };
      });
    }, { beforeLeaf: during });
  };
  const sameDirectory = ([leftDrive, leftParts], [rightDrive, rightParts]) =>
    capture(leftDrive, leftParts, before =>
      capture(rightDrive, rightParts, after =>
        before.leafInfo.id === after.leafInfo.id &&
        before.identities.join("/") === after.identities.join("/"),
      { leafDirectory: true }),
    { leafDirectory: true });
  const sameOrdinaryDirectory = (left, right) => sameDirectory(components(left), components(right));
  const sameRegistryAliasDirectory = (ordinary, registry) =>
    registry.includes("~") &&
    sameDirectory(components(ordinary), components(registry, { registryAlias: true }));
  return { measure, sameOrdinaryDirectory, sameRegistryAliasDirectory };
}

export async function loadWindowsMeasurementFactory() {
  assert.equal(process.platform, "win32");
  assert.equal(process.arch, "x64");
  const ffi = await import("bun:ffi");
  return () => openMeasurement(ffi);
}

export async function openWindowsMeasurement() {
  return (await loadWindowsMeasurementFactory())();
}

function openMeasurement(ffi) {
  const kernel = ffi.dlopen("kernel32.dll", {
    GetDriveTypeW: { args: ["ptr"], returns: "u32" },
    QueryDosDeviceW: { args: ["ptr", "ptr", "u32"], returns: "u32" },
    GetFileInformationByHandle: { args: ["u64", "ptr"], returns: "i32" },
    GetFileInformationByHandleEx: { args: ["u64", "i32", "ptr", "u32"], returns: "i32" },
    GetFileType: { args: ["u64"], returns: "u32" },
    ReadFile: { args: ["u64", "ptr", "u32", "ptr", "ptr"], returns: "i32" },
    CloseHandle: { args: ["u64"], returns: "i32" },
  });
  let ntdll;
  try {
    ntdll = ffi.dlopen("ntdll.dll", {
      NtCreateFile: { args: ["ptr", "u32", "ptr", "ptr", "ptr", "u32", "u32", "u32", "u32", "ptr", "u32"], returns: "i32" },
    });
  } catch (error) {
    kernel.close();
    throw error;
  }
  const { measure, sameOrdinaryDirectory, sameRegistryAliasDirectory } = measurement(ffi, ntdll.symbols, kernel.symbols);
  return {
    measure,
    sameOrdinaryDirectory,
    sameRegistryAliasDirectory,
    measurePayload(cacheRoot, kind, expected) {
      if (!Object.hasOwn(payloads, kind) || !/^[0-9a-f]{64}$/u.test(expected) || expected.length !== 64) {
        throw new Error("invalid Windows payload measurement input");
      }
      const [, rootParts] = components(cacheRoot);
      if (rootParts.at(-1) !== "win32-x64" || rootParts.at(-2) !== "native") {
        throw new Error("expected bounded Windows native cache root");
      }
      return measure(win32.join(cacheRoot, ...payloads[kind]), expected,
        kind === "skill" ? 256 * 1024 : 64 * 1024 * 1024);
    },
    close() {
      ntdll.close();
      kernel.close();
    },
  };
}
