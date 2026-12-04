import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, realpathSync } from "node:fs";
import { basename, dirname, relative, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { readFileSync } from "node:fs";
const compilerPath = process.env.SEMCTX_REFERENCE_COMPILER;
assert(compilerPath);
const pinned = createHash("sha256").update(readFileSync(compilerPath)).digest("hex");
assert.equal(pinned, "3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675");
const ts: typeof import("typescript") = (await import(pathToFileURL(compilerPath).href)).default;

assert.equal(Bun.version, "1.4.3");
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(ts.version, "5.9.3");
const root = realpathSync.native(process.cwd());
assert(!existsSync(resolve(root, "node_modules")));
const fixture = await Bun.stdin.json();
const files = new Map<string, [number, string]>(Object.entries(fixture.files));
const directories = new Set<string>(fixture.directories);
const entries = new Map([...directories].map(path => [path, {files: [] as string[], directories: [] as string[]}]));
for (const path of directories) {
  entries.get(dirname(path))?.directories.push(basename(path));
}
for (const path of files.keys()) {
  const parent = entries.get(dirname(path));
  assert(parent);
  parent.files.push(basename(path));
}
for (const value of entries.values()) {
  value.files.sort();
  value.directories.sort();
}
const actual = {...ts.sys};
const physicalRealpath = realpathSync.native;
const overlaysSeenByNode = new Set<string>();
if (process.env.SEMCTX_TS_OVERLAY_REALPATH === "1") {
  realpathSync.native = ((path, options) => {
    const encoding = typeof options === "object" ? options?.encoding : options;
    if (typeof path === "string") {
      const key = pathKey(path);
      if (vendor(key) && (files.has(key) || directories.has(key))) {
        overlaysSeenByNode.add(key);
        const identity = resolve(root, key);
        return encoding === "buffer" ? Buffer.from(identity) : identity;
      }
    }
    if (encoding === "buffer") return physicalRealpath(path, "buffer");
    return physicalRealpath(path, encoding);
  }) as typeof realpathSync.native;
}
const operations = new Set<string>();
const accessed = new Set<string>();
const unsupported = new Set<string>();
function pathKey(path: string) {
  return relative(root, resolve(root, path)).replaceAll(String.fromCharCode(92), "/");
}
function vendor(key: string) {
  return key === "node_modules" || key.startsWith("node_modules/");
}
function trace(name: string, key: string, result: unknown) {
  if (vendor(key) || /^(?:test\/)?tsconfig\.json$/u.test(key)) {
    operations.add(JSON.stringify([name,key,result !== undefined && result !== false]));
  }
}
function checkedRead(key: string) {
  if (!files.has(key)) return undefined;
  const text = fixture.contents[key];
  if (typeof text !== "string") {
    unsupported.add(key);
    throw new Error("Unretained dependency content " + key);
  }
  const bytes = Buffer.from(text, "base64");
  if (!accessed.has(key)) {
    const [size, hash] = files.get(key)!;
    assert.equal(bytes.length, size);
    assert.equal(createHash("sha256").update(bytes).digest("hex"), hash);
    accessed.add(key);
  }
  if (bytes[0] === 255 && bytes[1] === 254) return bytes.toString("utf16le",2);
  if (bytes[0] === 254 && bytes[1] === 255) {
    const end = bytes.length - bytes.length % 2;
    return bytes.subarray(2, end).swap16().toString("utf16le");
  }
  const start = bytes[0] === 239 && bytes[1] === 187 && bytes[2] === 191 ? 3 : 0;
  return bytes.toString("utf8",start);
}
ts.sys.readFile = (path, encoding) => {
  const key = pathKey(path);
  const result = vendor(key) ? checkedRead(key) : actual.readFile(path, encoding);
  trace("readFile", key, result);
  return result;
};
ts.sys.fileExists = path => {
  const key = pathKey(path);
  const result = vendor(key) ? files.has(key) : actual.fileExists(path);
  trace("fileExists", key, result);
  return result;
};
ts.sys.directoryExists = path => {
  const key = pathKey(path);
  const result = vendor(key) ? directories.has(key) : actual.directoryExists!(path);
  trace("directoryExists", key, result);
  return result;
};
ts.sys.realpath = path => {
  const key = pathKey(path);
  const result = vendor(key)
    ? (files.has(key) || directories.has(key) ? resolve(root,key) : path)
    : actual.realpath!(path);
  trace("realpath", key, result);
  return result;
};
const fallbackEntries = (actual as unknown as {
  getAccessibleFileSystemEntries(path: string): {files: string[], directories: string[]};
}).getAccessibleFileSystemEntries.bind(actual);
assert.equal(typeof fallbackEntries, "function");
function getEntries(path: string) {
  const key = pathKey(path);
  if (vendor(key)) return entries.get(key) ?? {files:[],directories:[]};
  const real = fallbackEntries(path);
  return key === "" ? {...real, directories:[...real.directories,"node_modules"].sort()} : real;
}
ts.sys.getDirectories = path => getEntries(path).directories.slice();
const matchFiles = (ts as unknown as {matchFiles(...args: unknown[]): string[]}).matchFiles.bind(ts);
assert.equal(typeof matchFiles, "function");
ts.sys.readDirectory = (path, extensions, excludes, includes, depth) =>
  matchFiles(path, extensions, excludes, includes, ts.sys.useCaseSensitiveFileNames, root, depth, getEntries, (entry: string) => ts.sys.realpath!(entry));

process.on("exit", () => {
  console.error(JSON.stringify({
    version: ts.version,
    operations:[...operations].sort().map(line => JSON.parse(line)),
    accessed:[...accessed].sort(),
    unsupported:[...unsupported].sort(),
    nodeRealpath:[...overlaysSeenByNode].sort(),
  }));
  assert.equal(unsupported.size,0);
});
