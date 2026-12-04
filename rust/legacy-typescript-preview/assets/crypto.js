export function createHash(name) {
  if (name !== "sha256") globalThis.refuseHost("node:crypto algorithm " + name);
  let input = "";
  return { update(text) { if (typeof text !== "string") globalThis.refuseHost("node:crypto nontext input"); input += text; return this; },
    digest(format) { if (format !== "hex") globalThis.refuseHost("node:crypto nonhex digest"); return globalThis.hostSha(input); } };
}
