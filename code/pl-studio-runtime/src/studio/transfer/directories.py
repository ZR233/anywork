"""Create only under the opened Workspace, without following any link."""
import os
import stat
import sys


def components(value):
    parts = value.split('/')
    if any(part in ('', '.', '..') for part in parts):
        raise ValueError('invalid transfer directory component')
    return parts


def child(parent, name, mode=None):
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    try:
        return os.open(name, flags, dir_fd=parent)
    except FileNotFoundError:
        if mode is None:
            raise
    try:
        os.mkdir(name, mode=mode, dir_fd=parent)
    except FileExistsError:
        pass
    return os.open(name, flags, dir_fd=parent)


def descend(parent, steps):
    result = os.dup(parent)
    try:
        for name, mode in steps:
            directory = child(result, name, mode)
            os.close(result)
            result = directory
        return os.dup(result)
    finally:
        os.close(result)


if len(sys.argv) == 3 and sys.argv[1] == 'available-space':
    space = os.statvfs(sys.argv[2])
    print(space.f_bavail * space.f_frsize)
    raise SystemExit(0)

anchor, relative, kind = sys.argv[1:]
if not anchor.startswith('/') or kind not in ('uploads', 'private', 'reap-proof'):
    raise ValueError('invalid transfer directory request')
root = os.open('/', os.O_RDONLY | os.O_DIRECTORY)
try:
    steps = [(name, None) for name in components(anchor[1:])] if anchor != '/' else []
    if kind != 'reap-proof':
        steps.extend((name, 0o777) for name in components(relative))
    if kind == 'private':
        steps[-1] = (steps[-1][0], 0o700)
    directory = descend(root, steps)
    try:
        info = os.fstat(directory)
        if kind == 'private' and (stat.S_IMODE(info.st_mode) != 0o700 or info.st_uid != os.geteuid()):
            raise PermissionError('private transfer directory needs owner permissions 0700')
        if kind == 'reap-proof':
            if stat.S_IMODE(info.st_mode) & 0o077 or info.st_uid != os.geteuid():
                raise PermissionError('invalid private transfer transaction')
            try:
                os.unlink('proof', dir_fd=directory)
            except FileNotFoundError:
                pass
            os.fsync(directory)
    finally:
        os.close(directory)
finally:
    os.close(root)
