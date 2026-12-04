export function isAbsolute(s) { return s.startsWith("/"); }
function normalize(s) {
  const segments = [];
  for (const piece of s.split("/")) {
    if (!piece || piece === ".") continue;
    if (piece === "..") {
      if (segments.length && segments.at(-1) !== "..") segments.pop();
      else if (!isAbsolute(s)) segments.push(piece);
    } else segments.push(piece);
  }
  return (isAbsolute(s) ? "/" : "") + segments.join("/") || ".";
}
export function resolve(...paths) {
  let s = "";
  while (paths.length) {
    const value = paths.pop();
    if (value) s = value + "/" + s;
    if (isAbsolute(s)) return normalize(s);
  }
  return normalize(globalThis.fixtureInput.config.repositoryRoot + "/" + s);
}
export function join(...paths) { return normalize(paths.filter(Boolean).join("/")); }
export function dirname(path) {
  const clean = path.replace(/\/+$/, "");
  const i = clean.lastIndexOf("/");
  return !clean && isAbsolute(path) || i === 0 ? "/" : i < 0 ? "." : clean.slice(0, i);
}
export function basename(path) { return path.replace(/\/+$/, "").split("/").at(-1); }
export function extname(path) {
  const name = basename(path), i = name.lastIndexOf(".");
  return i <= 0 || name === ".." ? "" : name.slice(i);
}
export function relative(a,b) {
  const x = resolve(a).split("/"), y = resolve(b).split("/");
  while (x.length && y.length && x[0] === y[0]) { x.shift(); y.shift(); }
  return x.map(() => "..").concat(y).filter(Boolean).join("/");
}
export const posix = { isAbsolute, resolve, join, dirname, basename, extname, relative };
export const sep = "/";
export function parse(path) {
  const base = basename(path), ext = extname(path);
  return { root: isAbsolute(path) ? "/" : "", dir: dirname(path), base, ext, name: base.slice(0, base.length - ext.length) };
}
