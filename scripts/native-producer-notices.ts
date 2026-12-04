import { createHash } from "node:crypto";
import { lstatSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

type CargoPackage = { name: string; version: string; manifest_path: string };

const engineNotices = [
  ["rquickjs", "LICENSE", "0517c7f76916dcc6557b3c0e1c077f14dd05bfe8e0d7d2a2fa298fe0d49a790a"],
  ["rquickjs-sys", "quickjs/LICENSE", "98de27cc1e8c21a61cb242021aeb5b3711d694fab59fd75ad5b84c36b2c86b7e"],
] as const;

export function legacyTypeScriptPins(root: string, name: string): [string, string][] {
  return readFileSync(join(root, "rust/legacy-typescript-preview", name), "utf8").trimEnd().split("\n").map(line => {
    const split = /^([a-f0-9]{64}) ([A-Za-z0-9_.+@/-]+)$/.exec(line);
    if (!split?.[1] || !split[2]) throw new Error("invalid build input coordinate");
    return [split[1], split[2]];
  });
}

export function pinnedLegacyTypeScript(path: string, digest: string): Buffer {
  const meta = lstatSync(path);
  if (!meta.isFile() || meta.size > 12 * 1024 * 1024) throw new Error("invalid build input: " + path);
  const bytes = readFileSync(path);
  if (createHash("sha256").update(bytes).digest("hex") !== digest) throw new Error("pinned build input digest mismatch: " + path);
  return bytes;
}

export function legacyTypeScriptNotices(root: string, reference: string, packages: CargoPackage[]): string[] {
  const notices: string[] = [];
  for (const [digest, path] of legacyTypeScriptPins(root, "notice-inputs")) notices.push(path + "\n" + pinnedLegacyTypeScript(join(reference, path), digest).toString("utf8"));
  for (const [name, path, digest] of engineNotices) {
    const engine = packages.find(pkg => pkg.name === name && pkg.version === "0.11.0");
    if (!engine) throw new Error("missing pinned engine dependency " + name);
    notices.push(name + "\n" + pinnedLegacyTypeScript(join(dirname(engine.manifest_path), path), digest).toString("utf8"));
  }
  return notices;
}

function checked(path: string, digest: string): Buffer {
  const stat = lstatSync(path);
  if (!stat.isFile() || stat.size > 2 * 1024 * 1024) throw new Error("invalid pinned input: " + path);
  const bytes = readFileSync(path);
  if (createHash("sha256").update(bytes).digest("hex") !== digest) {
    throw new Error("pinned input digest mismatch: " + path);
  }
  return bytes;
}

function pins(path: string): Array<[string, string]> {
  return readFileSync(path, "utf8").trimEnd().split(/\r?\n/u).map(line => {
    const match = /^([a-f0-9]{64}) ([A-Za-z0-9@._/-]+)$/.exec(line);
    if (!match?.[1] || !match[2]) throw new Error("invalid pin: " + path);
    return [match[1], match[2]];
  });
}

export function stagePinnedRustGrammar(root: string, vendor: string, staging: string): void {
  const grammar = pins(join(root, "rust/rust-extract/producer-inputs"));
  if (grammar.length !== 1 || grammar[0]?.[1] !== "tree-sitter-rust.wasm") {
    throw new Error("invalid Rust producer input coordinate");
  }
  const [digest, name] = grammar[0];
  writeFileSync(join(staging, name), checked(join(vendor, name), digest), { flag: "wx" });
}

export function rustObserverNotices(root: string, vendor: string, packages: CargoPackage[]): string[] {
  const notices: string[] = [];
  for (const [digest, relation] of pins(join(root, "rust/rust-extract/sealed-reader/notice-inputs"))) {
    if (relation === "rust-grammar/LICENSE") {
      notices.push(relation + "\n" + checked(join(vendor, "LICENSE"), digest).toString("utf8"));
      continue;
    }
    const match = /^(tree-sitter|wasmtime)@([0-9.]+)\/LICENSE$/.exec(relation);
    const library = match && packages.find(pkg =>
      pkg.name === match[1] && pkg.version === match[2]);
    if (!library) throw new Error("missing pinned engine notice");
    notices.push(relation + "\n" + checked(join(dirname(library.manifest_path), "LICENSE"), digest).toString("utf8"));
  }
  return notices;
}
