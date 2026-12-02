import { join } from "node:path";
import { compilerDirectoryEntries, compilerDirectoryExists, compilerFileExists, realpathSync, readCompiler } from "node:fs";
const ts = module.exports;
const caseSensitiveFileNames = process.platform === "linux";
function systemRealpath(path) {
  try {
    return realpathSync(path);
  } catch (error) {
    if (error.code === "ENOENT") return path;
    throw error;
  }
}
ts.setSys(new Proxy({
  args: [],
  newLine: "\n",
  useCaseSensitiveFileNames: caseSensitiveFileNames,
  write: () => refuseHost("typescript.System.write"),
  readFile: readCompiler,
  fileExists: compilerFileExists,
  directoryExists: compilerDirectoryExists,
  getExecutingFilePath: () => join(fixtureInput.sdk, "typescript.js"),
  getCurrentDirectory: () => fixtureInput.config.repositoryRoot,
  createHash: text => { traceHost("typescript.System.createHash"); return hostSha(text); },
  createSHA256Hash: text => { traceHost("typescript.System.createSHA256Hash"); return hostSha(text); },
  readDirectory: (path, extensions, excludes, includes, depth) => {
    traceHost("typescript.System.readDirectory");
    return ts.matchFiles(path, extensions, excludes, includes, caseSensitiveFileNames,
      fixtureInput.config.repositoryRoot, depth, compilerDirectoryEntries, systemRealpath);
  },
  getDirectories: path => {
    traceHost("typescript.System.getDirectories");
    return compilerDirectoryEntries(path).directories.slice();
  },
  realpath: systemRealpath,
}, { get(target,key) {
  if (Object.hasOwn(target,key)) return target[key];
  return refuseHost("typescript.System." + String(key));
} }));
export default ts;
