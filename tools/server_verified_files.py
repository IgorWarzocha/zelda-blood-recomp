"""Persistent content receipts, valid only for an unchanged filesystem object."""
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import sqlite3
import stat
import sys


EXCLUDED = {"native-artifacts", "native-eligibility", "native-offline-coverage",
            "native-preparation-outcomes"}


def identity(value):
    return [value.st_dev, value.st_ino, value.st_size, value.st_mtime_ns, value.st_ctime_ns]


def checked_path(root, name):
    relative = PurePosixPath(name)
    if (not name or relative.is_absolute() or "\\" in name or
            any(part in ("", ".", "..") for part in name.split("/")) or
            any(ord(c) < 32 or ord(c) == 127 for c in name)):
        raise ValueError("unsafe verified-file path")
    target = root.joinpath(*relative.parts)
    for path in (target, *target.parents):
        if path == root.parent:
            break
        if path.is_symlink():
            raise ValueError(f"symlink in verified destination: {path}")
    return target


class VerifiedFiles:
    def __init__(self, root):
        self.root = Path(root)
        self.database = sqlite3.connect(self.root.parent / ("." + self.root.name + ".verified.sqlite3"))
        self.database.execute("CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, identity TEXT, digest TEXT)")

    def close(self):
        self.database.commit()
        self.database.close()

    def remember(self, path, digest, stamp):
        if identity(path.stat()) != stamp:
            raise ValueError(f"file changed before receipt publication: {path}")
        self.database.execute("INSERT OR REPLACE INTO files VALUES (?, ?, ?)",
                              (str(path.relative_to(self.root)), json.dumps(stamp), digest))

    def digest(self, path, check=lambda: None):
        check()
        before = path.stat()
        if not stat.S_ISREG(before.st_mode):
            raise ValueError(f"not a regular verified file: {path}")
        stamp = identity(before)
        row = self.database.execute("SELECT identity, digest FROM files WHERE path=?",
                                    (str(path.relative_to(self.root)),)).fetchone()
        if row is not None and json.loads(row[0]) == stamp:
            digest = row[1]
        else:
            with path.open("rb") as source:
                if identity(os.fstat(source.fileno())) != stamp:
                    raise ValueError(f"file replaced before hashing: {path}")
                hasher = hashlib.sha256()
                while chunk := source.read(4 * 1024 * 1024):
                    check()
                    hasher.update(chunk)
                if identity(os.fstat(source.fileno())) != stamp:
                    raise ValueError(f"file changed while hashing: {path}")
            digest = hasher.hexdigest()
            self.remember(path, digest, stamp)
        if identity(path.stat()) != stamp:
            raise ValueError(f"file changed during validation: {path}")
        return {"identity": stamp, "sha256": digest}


def names(root, mode):
    def failed(error):
        raise error

    for directory, dirs, files in os.walk(root, followlinks=False, onerror=failed):
        if Path(directory) == root and mode.startswith("native"):
            dirs[:] = [name for name in dirs if name not in EXCLUDED and
                       not (len(name) == 64 and all(c in "0123456789abcdef" for c in name))]
        if mode not in ("native", "romfs-source"):
            for name in dirs:
                if (Path(directory) / name).is_symlink():
                    raise ValueError(f"symlink in verified mirror: {Path(directory) / name}")
        dirs[:] = sorted(name for name in dirs if not (Path(directory) / name).is_symlink())
        for name in sorted(files):
            path = Path(directory) / name
            # RomFS staging deliberately uses a symlink to the immutable game blob.
            if path.is_symlink() and mode != "romfs-source":
                if mode == "native":
                    continue
                raise ValueError(f"symlink in verified mirror: {path}")
            yield str(path.relative_to(root))


def snapshot(root, mode, selected=None, check=lambda: None):
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    if root.is_symlink():
        raise ValueError("verified root must not be a symlink")
    cache = VerifiedFiles(root)
    try:
        paths = sorted(selected) if selected is not None else list(names(root, mode))
        result = {}
        for name in paths:
            path = root / name if mode == "romfs-source" else checked_path(root, name)
            result[name] = cache.digest(path, check)
        validate(root, result, mode, selected)
        return result
    finally:
        cache.close()


def validate(root, records, mode, selected=None):
    if selected is None and set(names(root, mode)) != set(records):
        raise ValueError("verified input directory changed during snapshot")
    for name, record in records.items():
        path = root / name if mode == "romfs-source" else checked_path(root, name)
        if identity(path.stat()) != record["identity"]:
            raise ValueError(f"verified input changed: {path}")


def main():
    action, root, mode, manifest = sys.argv[1:5]
    root = Path(root)
    selected = json.loads(Path(manifest).read_text()) if manifest != "-" else None
    if action == "snapshot-existing":
        selected = [name for name in selected if checked_path(root, name).exists()]
        print(json.dumps(snapshot(root, mode, selected)))
    elif action == "snapshot":
        print(json.dumps(snapshot(root, mode, selected)))
    elif action == "prune":
        for name in set(names(root, mode)) - set(selected):
            checked_path(root, name).unlink()
        validate(root, selected, mode)
    elif action == "validate":
        validate(root, selected, mode, selected)
    else:
        raise ValueError("unknown verified mirror action")


if __name__ == "__main__":
    main()
