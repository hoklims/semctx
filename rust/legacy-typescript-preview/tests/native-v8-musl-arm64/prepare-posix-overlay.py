from pathlib import Path
import shutil
import sys

shared, output = map(Path, sys.argv[1:])
output.mkdir()
for name in ('overlay.py', 'vendor-archives.json', 'expected-read-paths.json', 'prepare-host-assets.py'):
    shutil.copyfile(shared / name, output / name)

for name in ('virtual-system', 'reference'):
    source = (shared / f'{name}.windows.ts').read_text(encoding='utf-8')
    for previous, replacement in (('assert.equal(process.platform, "win32");', 'assert.equal(process.platform, "linux");'),
                                  ('assert.equal(process.arch, "x64");', 'assert.equal(process.arch, "arm64");')):
        assert source.count(previous) == 1, (name, previous)
        source = source.replace(previous, replacement)
    if name == 'reference':
        tail = 'toolVersion:CONTROL_FRESHNESS_TOOL_VERSION,repositoryGraphHash,discovery}));'
        assert source.count(tail) == 1
        source = source.replace(tail, 'toolVersion:CONTROL_FRESHNESS_TOOL_VERSION,repositoryGraphHash,discovery,'
                                '\n  ...(process.env.SEMCTX_MUSL_TS_PUBLICATION_DTO === "1" ? {rows: {graph: indexed.analysis.graph, evidence: indexed.analysis.evidence, claims}} : {})}));')
    (output / f'{name}.linux.ts').write_text(source, encoding='utf-8')
