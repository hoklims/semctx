export function createHash(name) {
  if (name !== "sha256") refuseHost("node:crypto algorithm " + name);
  let input = "";
  return { update(text) { if (typeof text !== "string") refuseHost("node:crypto nontext input"); input += text; return this; },
    digest(format) { if (format !== "hex") refuseHost("node:crypto nonhex digest"); return hostSha(input); } };
}
