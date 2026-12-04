from pathlib import Path
import json,re,shutil,sys

producer,output=map(Path,sys.argv[1:])
assets=producer/'assets'
output.mkdir(exist_ok=False)
for name in ('builtin-modules.json','crypto.js','globals.js','posix.js','win32.js'):
    shutil.copyfile(assets/name,output/name)

def replace(source,old,new):
    if source.count(old)!=1:
        raise ValueError(f'Legacy observer host seam changed: {old}')
    return source.replace(old,new)

fs=(assets/'fs.js').read_text(encoding='utf-8')
fs=replace(fs,'const repositoryFiles = new Set([...files.keys(), ...inventoryOnly]);','''const retained = globalThis.fixtureInput.retainedDependencyInventory;
const retainedPaths = new Set((retained?.files ?? []).map(path => resolve(root, path)));
const repositoryFiles = new Set([...files.keys(), ...inventoryOnly, ...retainedPaths]);
function retainedRead(path) {
  if (!retainedPaths.has(path)) return files.get(path);
  return globalThis.readRetainedDependency(path) ?? globalThis.refuseHost("unretained dependency content: " + path);
}''')
fs=replace(fs,'for (const path of globalThis.fixtureInput.opaqueDirectories) dirs.add(path);','''for (const path of globalThis.fixtureInput.opaqueDirectories) dirs.add(path);
for (const path of retained?.dirs ?? []) dirs.add(resolve(root, path));''')
fs=replace(fs,'  if (!files.has(k)) throw missing(k);\n  return files.get(k);','  if (!files.has(k) && !retainedPaths.has(k)) throw missing(k);\n  return retainedRead(k);')
fs=replace(fs,'return files.get(compilerPath(path));','return retainedRead(compilerPath(path));')
fs=replace(fs,'return files.has(compilerPath(path));','return repositoryFiles.has(compilerPath(path));')
fs=replace(fs,'for (const name of files.keys()) if (dirname(name) === k)','for (const name of repositoryFiles) if (!inventoryOnly.has(name) && dirname(name) === k)')
(output/'fs.js').write_bytes(fs.encode())

compiler=(assets/'compiler.js').read_text(encoding='utf-8')
compiler=replace(compiler,'  return globalThis.refuseHost("typescript.System." + String(key));','''  if (globalThis.fixtureInput.bareObservationWitness === true && key === "getGlobalTypingsCacheLocation") {
    globalThis.traceHost("typescript.System.absentGlobalTypingsCache");
    return undefined;
  }
  return globalThis.refuseHost("typescript.System." + String(key));''')
(output/'compiler.js').write_bytes(compiler.encode())

observation=(producer/'src/observation.rs').read_text(encoding='utf-8')
seams=re.findall(r'ctx\.eval::<\(\), _>\(("globalThis\.module = .+?")\)\?;',observation)
if len(seams)!=1:
    raise ValueError('Legacy observer setup seam changed')
setup=replace(json.loads(seams[0]),'globalThis.fixtureInput = JSON.parse(fixtureText);','globalThis.fixtureInput = JSON.parse(fixtureText); globalThis.fixtureText = null;')
(output/'runtime-setup.js').write_bytes((setup+'\n').encode())
