import { basename, dirname, resolve, sep } from "node:path";
const root = globalThis.fixtureInput.config.repositoryRoot;
const sdk = globalThis.fixtureInput.sdk;
const files = new Map(globalThis.fixtureInput.files.map(f => [f.absPath, f.content]));
for (const [k,v] of Object.entries({...globalThis.fixtureInput.libraries, ...globalThis.fixtureInput.fixtureReads})) files.set(k, v);
const inventoryOnly = new Set(Object.keys(globalThis.fixtureInput.inventoryOnly));
const repositoryFiles = new Set([...files.keys(), ...inventoryOnly]);
const dirs = new Set();
for (const path of repositoryFiles) {
  for (let d = dirname(path); !dirs.has(d); d = dirname(d)) dirs.add(d);
}
for (const path of globalThis.fixtureInput.opaqueDirectories) dirs.add(path);
const ancestors = new Set();
for (let d = root; !ancestors.has(d); d = dirname(d)) ancestors.add(d);
function allowed(k) {
  return repositoryFiles.has(k) || dirs.has(k) || k.startsWith(root + sep) || k.startsWith(sdk + sep)
    || ancestors.has(dirname(k)) && ["node_modules", "package.json", "tsconfig.json"].includes(basename(k))
    || k.endsWith(sep + "node_modules" + sep + "@types") && ancestors.has(dirname(dirname(k)));
}
const knownCase = new Map([...dirs, ...repositoryFiles].map(path => [path.toLowerCase(), path]));
function pathFor(path) {
  const k = resolve(path);
  const known = knownCase.get(k.toLowerCase());
  if ((process.platform === "darwin" || process.platform === "win32") && known !== undefined && known !== k) {
    globalThis.rejectedCasePath ??= "off-case retained path refused: " + k + " (captured " + known + ")";
    throw new Error(globalThis.rejectedCasePath);
  }
  if (!allowed(k)) return globalThis.refuseHost("filesystem path outside captured fixture: " + k);
  return k;
}
function contentPath(path) {
  const k = pathFor(path);
  if (inventoryOnly.has(k)) return globalThis.refuseHost("content operation on inventory-only path: " + k);
  return k;
}
function compilerPath(path) {
  const k = contentPath(path);
  if (k === globalThis.fixtureInput.compilerRefusedManifest) {
    return globalThis.refuseHost("compiler operation on inert build manifest: " + k);
  }
  return k;
}
function missing(path) { return Object.assign(new Error("Missing " + path), { code: "ENOENT" }); }
export function readFileSync(path) { globalThis.traceHost("readFileSync");
  const k = contentPath(path);
  if (!files.has(k)) throw missing(k);
  return files.get(k);
}
export function statSync(path) { globalThis.traceHost("statSync");
  const k = pathFor(path);
  if (!repositoryFiles.has(k) && !dirs.has(k)) throw missing(k);
  return { isFile: () => repositoryFiles.has(k), isDirectory: () => dirs.has(k), isSymbolicLink: () => false };
}
export const lstatSync = statSync;
export function existsSync(path) { globalThis.traceHost("existsSync"); const k = pathFor(path); return repositoryFiles.has(k) || dirs.has(k); }
export function realpathSync(path) { globalThis.traceHost("realpathSync");
  const k = pathFor(path);
  if (!existsSync(k)) throw missing(k);
  return k;
}
realpathSync.native = realpathSync;
export function readdirSync(path, options) { globalThis.traceHost("readdirSync");
  const k = pathFor(path);
  if (!k.startsWith(root + sep) && k !== root || globalThis.fixtureInput.opaqueDirectories.includes(k)) {
    return globalThis.refuseHost("filesystem enumeration outside captured fixture: " + k);
  }
  if (!dirs.has(k)) throw missing(k);
  return [...dirs, ...repositoryFiles].filter(p => p !== k && dirname(p) === k).map(p => {
    const name = basename(p);
    return options?.withFileTypes ? {name, ...statSync(p)} : name;
  });
}
function refused() { return globalThis.refuseHost("node:fs unsupported operation"); }
export const writeSync=refused, fsyncSync=refused, closeSync=refused, mkdirSync=refused, mkdtempSync=refused, openSync=refused,
  readlinkSync=refused, renameSync=refused, rmSync=refused, writeFileSync=refused;
export function readCompiler(path) { globalThis.traceHost("readCompiler"); return files.get(compilerPath(path)); }
export function compilerFileExists(path) { globalThis.traceHost("compilerFileExists"); return files.has(compilerPath(path)); }
export function compilerDirectoryExists(path) { globalThis.traceHost("compilerDirectoryExists"); return dirs.has(compilerPath(path)); }
export function compilerRealpath(path) { return realpathSync(compilerPath(path)); }

export function compilerDirectoryEntries(path) {
  const k = compilerPath(path);
  const workspace = resolve(root, ".semctx");
  const git = resolve(root, ".git");
  if (k !== root && !k.startsWith(root + sep) || k === workspace || k.startsWith(workspace + sep)
      || k === git || k.startsWith(git + sep)) {
    return globalThis.refuseHost("typescript.System unretained directory enumeration: " + k);
  }
  globalThis.traceHost("typescript.System.directoryEntries");
  const entries = { files: [], directories: [] };
  if (!dirs.has(k)) return entries;
  for (const name of files.keys()) if (dirname(name) === k) entries.files.push(basename(name));
  for (const name of dirs) if (name !== k && dirname(name) === k) entries.directories.push(basename(name));
  entries.files.sort();
  entries.directories.sort();
  return entries;
}
