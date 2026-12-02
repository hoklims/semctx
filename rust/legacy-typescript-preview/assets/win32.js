import * as slash from "./posix.js";

const backslashes = value => value.replaceAll("/", "\\");
const driveRoot = /^[A-Za-z]:\\/;
const drivePrefix = /^[A-Za-z]:/;
export const sep = "\\";
export const posix = slash.posix;

function ordinary(value) {
  const path = backslashes(value);
  if (path.startsWith(sep) || drivePrefix.test(path) && !driveRoot.test(path)) {
    throw new Error("Windows nonlocal or positioned path refused: " + value);
  }
  const remainder = driveRoot.test(path) ? path.slice(3) : path;
  for (const component of remainder.split(sep)) {
    if (!component || component === "." || component === "..") continue;
    if (/[<>:"|?*]/.test(component) || [...component].some(character => character.charCodeAt(0) < 32)
      || /[ .]$/.test(component)
      || /^(con|nul|prn|aux|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)/i.test(component)) {
      throw new Error("Windows nonordinary path refused: " + value);
    }
  }
  return path;
}

export function isAbsolute(path) {
  return driveRoot.test(ordinary(path));
}

function normalize(path) {
  const root = driveRoot.test(path) ? path.slice(0, 3) : "";
  const parts = [];
  for (const item of path.slice(root.length).split(sep)) {
    if (!item || item === ".") continue;
    if (item === "..") {
      if (parts.length && parts.at(-1) !== "..") parts.pop();
      else if (!root) parts.push(item);
    } else parts.push(item);
  }
  return root + parts.join(sep) || ".";
}

export function resolve(...paths) {
  let result = ordinary(globalThis.fixtureInput.config.repositoryRoot);
  for (const value of paths) {
    if (!value) continue;
    const path = ordinary(value);
    result = driveRoot.test(path) ? path : result + sep + path;
  }
  return normalize(result);
}

export function join(...paths) {
  return normalize(ordinary(paths.filter(Boolean).join(sep)));
}

export function dirname(value) {
  const path = ordinary(value);
  const root = driveRoot.test(path) ? path.slice(0, 3) : "";
  const rest = path.slice(root.length).replace(/\\+$/, "");
  const at = rest.lastIndexOf(sep);
  return at < 0 ? root || "." : root + rest.slice(0, at);
}

export function basename(value) {
  const path = ordinary(value);
  const rest = driveRoot.test(path) ? path.slice(3) : path;
  return rest.replace(/\\+$/, "").split(sep).at(-1);
}

export function extname(path) {
  const name = basename(path), index = name.lastIndexOf(".");
  return index <= 0 || name === ".." ? "" : name.slice(index);
}

export function relative(from, to) {
  const left = resolve(from).split(sep), right = resolve(to).split(sep);
  if (left[0].toLowerCase() !== right[0].toLowerCase()) return resolve(to);
  while (left.length && right.length && left[0].toLowerCase() === right[0].toLowerCase()) {
    left.shift();
    right.shift();
  }
  return left.map(() => "..").concat(right).join(sep);
}

export function parse(value) {
  const path = ordinary(value), base = basename(path), ext = extname(path);
  return { root: driveRoot.test(path) ? path.slice(0, 3) : "", dir: dirname(path), base, ext, name: base.slice(0, base.length - ext.length) };
}
