{
  const host = globalThis.Bun;
  const legacyGlob = host.Glob;
  const literals = new Set(JSON.parse(globalThis.fixtureInput.fixtureReads[
    globalThis.fixtureInput.config.repositoryRoot + "/.semctx/config.json"
  ]).exclude);

  class TypeScriptPythonGlob {
    static patterns = new Map([
      ["src/*.ts", path => /^src\/[^/]*\.ts$/.test(path)],
      ["**/*.py", path => path.endsWith(".py")],
    ]);

    constructor(pattern) {
      const match = TypeScriptPythonGlob.patterns.get(pattern);
      if (match !== undefined) {
        this.match = match;
      } else if (literals.has(pattern)) {
        this.match = path => path === pattern;
      } else {
        const legacy = new legacyGlob(pattern);
        this.match = path => legacy.match(path);
      }
    }

    scanSync() {
      return globalThis.refuseHost("Bun.Glob.scanSync");
    }
  }

  globalThis.Bun = new Proxy(host, {
    get(target, key) {
      return key === "Glob" ? TypeScriptPythonGlob : Reflect.get(target, key);
    },
  });
}
