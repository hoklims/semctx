import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, realpathSync } from "node:fs";
import { pathToFileURL } from "node:url";

const compiler = process.env.SEMCTX_REFERENCE_COMPILER;
assert(compiler);
const hash = (data: string | Buffer) => createHash("sha256").update(data).digest("hex");
assert.equal(hash(readFileSync(compiler)), "3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675");
const ts: typeof import("typescript") = (await import(pathToFileURL(compiler).href)).default;
assert.equal(Bun.version, "1.4.3");
assert.equal(process.platform, "win32");
assert.equal(process.arch, "x64");
assert.equal(ts.version, "5.9.3");

const normalize = (value: string) => value.replaceAll(String.fromCharCode(92), "/");
const prefix = normalize(realpathSync.native(process.cwd())) + "/";
const relative = (path: string) => {
  const name = normalize(path);
  return name.slice(0, prefix.length).toLowerCase() === prefix.toLowerCase()
    ? name.slice(prefix.length)
    : undefined;
};
const calls = new Set<string>();
function record(operation: string, input: string, result: boolean | string | null) {
  const name = relative(input);
  const scope = name?.toLowerCase();
  if (scope !== "node_modules" && !scope?.startsWith("node_modules/")) return;
  if (operation === "realpath" && typeof result === "string") {
    const target = relative(result);
    assert(target !== undefined, "physical dependency realpath escaped the repository");
    result = target;
  }
  calls.add(JSON.stringify([operation, name, result]));
  assert(calls.size <= 16384, "Windows physical dependency probe limit");
}

const system = ts.sys;
const readFile = system.readFile.bind(system);
const fileExists = system.fileExists.bind(system);
const directoryExists = system.directoryExists.bind(system);
const realpath = system.realpath?.bind(system);
assert(realpath);
system.readFile = (path, encoding) => {
  const result = readFile(path, encoding);
  record("readFile", path, result === undefined ? null : hash(result));
  return result;
};
system.fileExists = path => {
  const result = fileExists(path);
  record("fileExists", path, result);
  return result;
};
system.directoryExists = path => {
  const result = directoryExists(path);
  record("directoryExists", path, result);
  return result;
};
system.realpath = path => {
  const result = realpath(path);
  record("realpath", path, result);
  return result;
};
process.on("exit", () => {
  console.error(JSON.stringify({version: ts.version, probes: [...calls].sort().map(line => JSON.parse(line))}));
});
