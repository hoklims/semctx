import { join } from "node:path";
import { compilerDirectoryEntries, compilerDirectoryExists, compilerFileExists, compilerRealpath, readCompiler } from "node:fs";
const ts = module.exports;
const caseSensitiveFileNames = process.platform === "linux";
function systemRealpath(path) {
  try {
    return compilerRealpath(path);
  } catch (error) {
    if (error.code === "ENOENT") return path;
    throw error;
  }
}
ts.setSys(new Proxy({
  args: [],
  newLine: "\n",
  useCaseSensitiveFileNames: caseSensitiveFileNames,
  write: () => globalThis.refuseHost("typescript.System.write"),
  readFile: readCompiler,
  fileExists: compilerFileExists,
  directoryExists: compilerDirectoryExists,
  getExecutingFilePath: () => join(globalThis.fixtureInput.sdk, "typescript.js"),
  getCurrentDirectory: () => globalThis.fixtureInput.config.repositoryRoot,
  createHash: text => { globalThis.traceHost("typescript.System.createHash"); return globalThis.hostSha(text); },
  createSHA256Hash: text => { globalThis.traceHost("typescript.System.createSHA256Hash"); return globalThis.hostSha(text); },
  readDirectory: (path, extensions, excludes, includes, depth) => {
    globalThis.traceHost("typescript.System.readDirectory");
    return ts.matchFiles(path, extensions, excludes, includes, caseSensitiveFileNames,
      globalThis.fixtureInput.config.repositoryRoot, depth, compilerDirectoryEntries, systemRealpath);
  },
  getDirectories: path => {
    globalThis.traceHost("typescript.System.getDirectories");
    return compilerDirectoryEntries(path).directories.slice();
  },
  realpath: systemRealpath,
}, { get(target,key) {
  if (Object.hasOwn(target,key)) return target[key];
  return globalThis.refuseHost("typescript.System." + String(key));
} }));
export default ts;
