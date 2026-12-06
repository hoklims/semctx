import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import tarfile

PACKAGE = 'node_modules/zod'
NAME = re.compile(r'[A-Za-z0-9._-]{1,128}\Z')
MAX_BYTES = 16 * 1024 * 1024
MAX_ENTRIES = 2048


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def archive_ledger(archive, manifest, lock):
    root, entry = lock['packages'][''], lock['packages'][PACKAGE]
    for key in ('name', 'version', 'dependencies', 'devDependencies', 'peerDependencies'):
        require(root.get(key) == manifest.get(key), 'root manifest and lock differ')
    require(lock['lockfileVersion'] == 2 and 'zod' in root['devDependencies'],
            'unsupported lock')
    version = entry['version']
    require(re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', version) and
            entry['resolved'] == f'https://registry.npmjs.org/zod/-/zod-{version}.tgz',
            'unexpected archive coordinates')
    require(entry['integrity'] == 'sha512-' + base64.b64encode(
        hashlib.sha512(archive).digest()).decode('ascii'), 'lock archive SRI mismatch')
    files, dirs, names, contents = {}, {'node_modules', PACKAGE}, set(), {}
    case_paths = {}
    total = 0
    with tarfile.open(fileobj=io.BytesIO(archive), mode='r|gz') as package:
        for member in package:
            parts = member.name.split('/')
            require(len(names) < MAX_ENTRIES and len(parts) <= 12 and len(parts) >= 2
                    and parts[0] == 'package' and all(
                        NAME.fullmatch(p) and p not in ('.', '..', 'node_modules')
                        for p in parts[1:]), 'unsupported archive inventory')
            path = PACKAGE + '/' + '/'.join(parts[1:])
            require(path not in names, 'duplicate archive entry')
            names.add(path)
            for i in range(3, len(path.split('/')) + 1):
                prefix = '/'.join(path.split('/')[:i])
                require(case_paths.setdefault(prefix.lower(), prefix) == prefix,
                        'folded archive path collision')
            dirs.update(str(parent) for parent in Path(path).parents if str(parent) != '.')
            if member.isdir():
                dirs.add(path)
                continue
            total += member.size
            require(member.isfile() and total <= MAX_BYTES, 'unsupported archive entry')
            data = package.extractfile(member).read()
            require(len(data) == member.size, 'archive entry size mismatch')
            files[path] = [len(data), hashlib.sha256(data).hexdigest()]
            if path.endswith(('/package.json', '/tsconfig.json', '.d.ts', '.d.mts', '.d.cts')):
                contents[path] = data.decode('utf-8')
    require(not (files.keys() & dirs), 'archive file/directory collision')
    installed_meta = json.loads(contents[PACKAGE + '/package.json'])
    require(installed_meta['name'] == 'zod' and installed_meta['version'] == version
            and not any(installed_meta.get(key) for key in
                        ('dependencies', 'optionalDependencies', 'bin')), 'unexpected package')
    return {'files': files, 'directories': sorted(dirs)}, contents


def verify_tree(root, ledger):
    files, dirs = dict(ledger['files']), set(ledger['directories'])

    def visit(path):
        require(path in dirs, f'unexpected directory {path}')
        dirs.remove(path)
        with os.scandir(root / path) as children:
            for child in children:
                key = f'{path}/{child.name}'
                info = child.stat(follow_symlinks=False)
                if stat.S_ISDIR(info.st_mode):
                    visit(key)
                    continue
                require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and key in files,
                        f'unexpected file {key}')
                size, expected = files.pop(key)
                require(info.st_size == size, f'unexpected size {key}')
                with os.fdopen(os.open(child.path, os.O_RDONLY | os.O_NOFOLLOW), 'rb') as src:
                    payload = src.read(size + 1)
                require(hashlib.sha256(payload).hexdigest() == expected, f'changed file {key}')

    require(stat.S_ISDIR((root / 'node_modules').lstat().st_mode), 'unsupported dependency root')
    visit('node_modules')
    require(not files and not dirs, 'incomplete installed tree')


def assert_bun_trace(trace, ledger):
    calls = {(op, path, result) for op, path, result in trace['calls']}
    require(trace['version'] == '5.9.3', 'unexpected TypeScript trace version')
    for leaf in ('package.json', 'v3/ZodError.d.cts'):
        path = PACKAGE + '/' + leaf
        require(('readFile', path, True) in calls and path in ledger['files'],
                f'no positive read {path}')
    missing = PACKAGE + '/v3/ZodError.cts'
    require(('fileExists', missing, False) in calls and missing not in ledger['files'],
            'no negative resolution probe')
