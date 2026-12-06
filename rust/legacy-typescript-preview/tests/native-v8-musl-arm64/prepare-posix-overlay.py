from pathlib import Path
import shutil
import sys

shared, output = map(Path, sys.argv[1:3])
architecture = sys.argv[3] if len(sys.argv) == 4 else "arm64"
assert architecture in {"arm64", "x64"}
output.mkdir()
for name in ('overlay.py', 'vendor-archives.json', 'expected-read-paths.json', 'prepare-host-assets.py'):
    shutil.copyfile(shared / name, output / name)

for name in ('virtual-system', 'reference'):
    source = (shared / f'{name}.windows.ts').read_text(encoding='utf-8')
    for previous, replacement in (('assert.equal(process.platform, "win32");', 'assert.equal(process.platform, "linux");'),
                                  ('assert.equal(process.arch, "x64");', f'assert.equal(process.arch, "{architecture}");')):
        assert source.count(previous) == 1, (name, previous)
        source = source.replace(previous, replacement)
    (output / f'{name}.linux.ts').write_text(source, encoding='utf-8')
