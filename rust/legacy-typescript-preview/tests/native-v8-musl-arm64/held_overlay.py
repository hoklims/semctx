from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import stat

FLAGS = os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK

def digest(data):
    return hashlib.sha256(data).hexdigest()

def opened(path):
    assert path.is_absolute()
    fd = os.open('/', FLAGS | os.O_DIRECTORY)
    try:
        for index, name in enumerate(path.parts[1:]):
            directory = index + 2 < len(path.parts)
            child = os.open(name, FLAGS | (os.O_DIRECTORY if directory else 0), dir_fd=fd)
            os.close(fd)
            fd = child
        return fd
    except BaseException:
        os.close(fd)
        raise

def sampled(fd):
    before = os.fstat(fd)
    assert stat.S_ISREG(before.st_mode) and before.st_nlink <= 1 and before.st_size <= 12 * 1024 * 1024
    data = os.pread(fd, before.st_size + 1, 0)
    identity = lambda value: (value.st_dev, value.st_ino, value.st_nlink, value.st_size, value.st_mtime_ns, value.st_ctime_ns)
    assert len(data) == before.st_size and identity(before) == identity(os.fstat(fd))
    return identity(before), data

def check_dependency_tree(root, ledger):
    directories = set(ledger['directories'])
    files = set(ledger['files'])
    pending = ['node_modules']
    while pending:
        path = pending.pop()
        member = root / path
        mode = member.lstat().st_mode
        if path in directories and stat.S_ISDIR(mode):
            directories.remove(path)
            with os.scandir(member) as children:
                for child in children:
                    child_path = f'{path}/{child.name}'
                    if child_path not in directories and child_path not in files:
                        raise ValueError(f'unexpected dependency member: {child_path}')
                    pending.append(child_path)
        elif path in files and stat.S_ISREG(mode):
            files.remove(path)
        else:
            raise ValueError(f'unexpected dependency member: {path}')
    if directories or files:
        raise ValueError('incomplete dependency tree')


@contextmanager
def retain(capture, overlay, probe, physical=False):
    retained = {}
    ledger = json.loads(overlay['metadata']) if physical else None
    dependency_root = Path(capture['root']) if physical else probe / 'held-dependencies'
    if not physical:
        dependency_root.mkdir()
    with ExitStack() as stack:
        def add(path, expected=None):
            fd = opened(path)
            stack.callback(os.close, fd)
            identity, data = sampled(fd)
            assert identity[2] == 1
            if expected is not None:
                assert data == expected
            assert path not in retained
            retained[path] = (fd, identity, digest(data))
            return data

        def check():
            if ledger is not None:
                check_dependency_tree(dependency_root, ledger)
            for path, (fd, identity, fingerprint) in retained.items():
                current = opened(path)
                try:
                    for current_fd in (fd, current):
                        observed, data = sampled(current_fd)
                        if observed != identity or digest(data) != fingerprint:
                            raise ValueError(f'late retained input: {path}')
                finally:
                    os.close(current)

        for file in capture['files']:
            file['content'] = add(Path(file['absPath']), file['content'].encode()).decode()
        for path, source in capture['fixtureReads'].items():
            capture['fixtureReads'][path] = add(Path(path), source.encode()).decode()
        for path, fingerprint in capture['inventoryOnly'].items():
            assert digest(add(Path(path))) == fingerprint
        for path in ('.git/HEAD', '.git/index'):
            add(Path(capture['root']) / path)
        if ledger is not None:
            check_dependency_tree(dependency_root, ledger)
            for path, (size, fingerprint) in ledger['files'].items():
                data = add(dependency_root / path)
                assert len(data) == size and digest(data) == fingerprint
        for path, source in overlay['contents'].items():
            relative = Path(path)
            assert not relative.is_absolute() and relative.parts[0] == 'node_modules' and '..' not in relative.parts
            member = dependency_root / relative
            data = source.encode()
            if physical:
                fd, _, _ = retained[member]
                assert sampled(fd)[1] == data
            else:
                member.parent.mkdir(parents=True, exist_ok=True)
                with member.open('xb') as file:
                    file.write(data)
                overlay['contents'][path] = add(member, data).decode()
        check()
        yield check, dependency_root / 'node_modules/type-fest/package.json'
