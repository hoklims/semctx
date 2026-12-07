import base64
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tarfile

fixture, archive = [Path(argument).resolve(strict=True) for argument in sys.argv[1:]]
head = '03eb2100fc59b8f6e57c7e8f205a19a0634a3708'
assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=fixture).decode().strip() == head
lock = subprocess.check_output(['git', 'show', 'HEAD:package-lock.json'], cwd=fixture)
assert (fixture / 'package-lock.json').read_bytes() == lock
pin = json.loads(lock)['dependencies']['typescript']
assert pin['version'] == '3.7.2' and pin['resolved'] == 'https://registry.npmjs.org/typescript/-/typescript-3.7.2.tgz'
assert archive.stat().st_size == 8897026
raw = archive.read_bytes()
sri = 'sha512-' + base64.b64encode(hashlib.sha512(raw).digest()).decode()
assert sri == pin['integrity']
assert not (fixture / 'node_modules').exists()
package = fixture / 'node_modules/typescript'
package.mkdir(parents=True)
seen = set()
total = count = 0
with tarfile.open(fileobj=io.BytesIO(raw), mode='r:gz') as tree:
    for member in tree:
        relative = PurePosixPath(member.name)
        assert not relative.is_absolute() and relative.parts[0] == 'package'
        assert '..' not in relative.parts and '\\' not in member.name
        destination = package.joinpath(*relative.parts[1:])
        assert destination not in seen and len(seen) < 1024
        seen.add(destination)
        if member.isdir():
            destination.mkdir(parents=True, exist_ok=True)
        else:
            assert member.isfile() and 0 <= member.size <= 12 * 1024 * 1024
            total += member.size
            count += 1
            assert total <= 64 * 1024 * 1024
            destination.parent.mkdir(parents=True, exist_ok=True)
            with destination.open('xb') as output:
                shutil.copyfileobj(tree.extractfile(member), output)
checked = json.loads((package / 'package.json').read_bytes())
assert checked['name'] == 'typescript' and checked['version'] == pin['version']
assert count == 167 and total == 50526438
print(json.dumps({'archiveSha256': hashlib.sha256(raw).hexdigest(),
                  'lockSha256': hashlib.sha256(lock).hexdigest(), 'sri': sri, 'files': count, 'bytes': total}))
