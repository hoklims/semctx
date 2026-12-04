globalThis.hostTrace = Object.create(null);
globalThis.traceHost = name => { globalThis.hostTrace[name] = (globalThis.hostTrace[name] ?? 0) + 1; };
globalThis.refuseHost = name => {
  globalThis.rejectedHostOperation ??= name;
  throw new Error("Unimplemented fixture host operation: " + name);
};
globalThis.TextEncoder = class {
  encode(text = "") {
    const bytes = [];
    for (const char of String(text)) {
      let cp = char.codePointAt(0);
      if (0xd800 <= cp && cp <= 0xdfff) cp = 0xfffd;
      if (cp < 0x80) bytes.push(cp);
      else if (cp < 0x800) bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 63));
      else if (cp < 0x10000) bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 63), 0x80 | (cp & 63));
      else bytes.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 63), 0x80 | ((cp >> 6) & 63), 0x80 | (cp & 63));
    }
    return Uint8Array.from(bytes);
  }
};
globalThis.TextDecoder = class {
  decode() { return globalThis.refuseHost("TextDecoder.decode"); }
};

const availablePaths = [...globalThis.fixtureInput.files.map(file => file.absPath), ...Object.keys(globalThis.fixtureInput.fixtureReads), ...Object.keys(globalThis.fixtureInput.inventoryOnly)];
const expectedPaths = new Set(globalThis.fixtureInput.repositoryInventory);
const available = new Set(availablePaths);
if (availablePaths.length !== available.size || expectedPaths.size !== available.size || [...expectedPaths].some(path => !available.has(path))) {
  const absent = [...expectedPaths].filter(path => !available.has(path));
  throw new Error("Incomplete enumerated repository source capture: " + absent.join(", "));
}
