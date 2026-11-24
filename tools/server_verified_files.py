"""Persistent content receipts, valid only for an unchanged filesystem object."""
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import sqlite3
import stat


def identity(value):
    return [value.st_dev, value.st_ino, value.st_size, value.st_mtime_ns, value.st_ctime_ns]


def relative_target(root, name):
    relative = PurePosixPath(name)
    if (not name or relative.is_absolute() or "\\" in name or
            any(part in ("", ".", "..") for part in name.split("/")) or
            any(ord(c) < 32 or ord(c) == 127 for c in name)):
        raise ValueError("unsafe verified-file path")
    target = root.joinpath(*relative.parts)
    return target


def checked_path(root, name):
    target = relative_target(root, name)
    for path in (target, *target.parents):
        if path == root.parent:
            break
        if path.is_symlink():
            raise ValueError(f"symlink in verified destination: {path}")
    return target


class Parents:
    def __init__(self, root):
        self.root = root
        self.identities = {}

    def directory(self, path):
        if path in self.identities:
            return
        if path != self.root:
            self.directory(path.parent)
        value = path.stat(follow_symlinks=False)
        if not stat.S_ISDIR(value.st_mode):
            raise ValueError(f"symlink or non-directory in verified tree: {path}")
        self.identities[path] = identity(value)

    def target(self, name):
        target = relative_target(self.root, name)
        self.directory(target.parent)
        return target

    def validate(self, allow_additions=False):
        for path, stamp in self.identities.items():
            current = path.stat(follow_symlinks=False)
            actual = identity(current)
            # A frozen explicit file selection can coexist with new immutable
            # outputs. Its parent must remain the same real directory; every
            # selected file still retains its complete identity/content guard.
            unchanged = actual[:2] == stamp[:2] if allow_additions else actual == stamp
            if not stat.S_ISDIR(current.st_mode) or not unchanged:
                raise ValueError(f"verified input directory changed: {path}")


class VerifiedFiles:
    def __init__(self, root):
        self.root = Path(root)
        self.database = sqlite3.connect(self.root.parent / ("." + self.root.name + ".verified.sqlite3"),
                                       isolation_level=None, timeout=30)
        # Publication and mirror verification have separate thread-owned
        # connections. Never retain a writer transaction across hashing/IO.
        self.database.execute("PRAGMA journal_mode=WAL")
        self.database.execute("PRAGMA synchronous=NORMAL")
        self.database.execute("CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, identity TEXT, digest TEXT)")

    def close(self):
        self.database.commit()
        self.database.close()

    def remember(self, path, digest, stamp, *, follow=True):
        current = path.stat(follow_symlinks=follow)
        if not stat.S_ISREG(current.st_mode) or identity(current) != stamp:
            raise ValueError(f"file changed before receipt publication: {path}")
        self.database.execute("INSERT OR REPLACE INTO files VALUES (?, ?, ?)",
                              (str(path.relative_to(self.root)), json.dumps(stamp), digest))

    def digest(self, path, check=lambda: None, advance=lambda size, hashed: None, follow=False,
               *, observed=None, single_pass=False):
        check()
        before = observed if observed is not None else path.stat(follow_symlinks=follow)
        if not stat.S_ISREG(before.st_mode):
            raise ValueError(f"not a regular verified file: {path}")
        stamp = identity(before)
        name = str(path.relative_to(self.root))
        row = self.database.execute(
            "SELECT identity, digest FROM files WHERE path=?", (name,)).fetchone()
        if row is not None and json.loads(row[0]) == stamp:
            digest = row[1]
            advance(before.st_size, False)
        else:
            with path.open("rb") as source:
                if identity(os.fstat(source.fileno())) != stamp:
                    raise ValueError(f"file replaced before hashing: {path}")
                hasher = hashlib.sha256()
                while chunk := source.read(4 * 1024 * 1024):
                    check()
                    hasher.update(chunk)
                    advance(len(chunk), True)
                if identity(os.fstat(source.fileno())) != stamp:
                    raise ValueError(f"file changed while hashing: {path}")
            digest = hasher.hexdigest()
            self.remember(path, digest, stamp, follow=follow)
        # Explicit immutable selections need one observation on a receipt hit.
        # Changed bytes retain both fd guards and remember's named-file guard.
        if not single_pass and identity(path.stat(follow_symlinks=follow)) != stamp:
            raise ValueError(f"file changed during validation: {path}")
        return {"identity": stamp, "sha256": digest}
