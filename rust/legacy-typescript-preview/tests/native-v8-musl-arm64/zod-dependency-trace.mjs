const root = process.cwd();
const calls = new Map();
for (const name of ['fileExists', 'readFile', 'realpath', 'directoryExists']) {
  const prior = ts.sys[name];
  ts.sys[name] = function (path, ...args) {
    const result = prior.call(this, path, ...args);
    if (path.startsWith(root + '/node_modules/zod')) {
      const shown = path.slice(root.length + 1);
      const outcome = name==='readFile' ? typeof result === 'string' : name==='realpath' && typeof result==='string' ? result.replace(root+'/', '') : result;
      calls.set(JSON.stringify([name, shown, outcome]), true);
    }
    return result;
  };
}
process.on('exit', () => {
  const { writeFileSync } = require('node:fs');
  writeFileSync(process.env.SEMCTX_TRACE_OUTPUT, JSON.stringify({ version: ts.version, calls: [...calls.keys()].sort().map(key=>JSON.parse(key)) },null,2)+'\n');
});
