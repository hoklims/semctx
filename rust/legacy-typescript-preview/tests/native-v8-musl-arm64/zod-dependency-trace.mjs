import { writeFileSync } from "node:fs";

export function traceZodDependencyReads(ts) {
  const root = process.cwd();
  const calls = new Set();
  for (const name of ["fileExists", "readFile", "realpath", "directoryExists"]) {
    const prior = ts.sys[name];
    ts.sys[name] = function (path, ...args) {
      const result = prior.call(this, path, ...args);
      if (path.startsWith(root + "/node_modules/zod")) {
        const shown = path.slice(root.length + 1);
        const outcome = name === "readFile" ? typeof result === "string"
          : name === "realpath" && typeof result === "string" ? result.replace(root + "/", "") : result;
        calls.add(JSON.stringify([name, shown, outcome]));
      }
      return result;
    };
  }
  process.on("exit", () => {
    const trace = { version: ts.version, calls: [...calls].sort().map(key => JSON.parse(key)) };
    writeFileSync(process.env.SEMCTX_TRACE_OUTPUT, JSON.stringify(trace, null, 2) + "\n");
  });
}
