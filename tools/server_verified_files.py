"""Persistent content receipts, valid only for an unchanged filesystem object."""
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import sqlite3
import stat
import sys
import time


EXCLUDED = {"native-artifacts", "native-eligibility", "native-offline-coverage",
            "native-preparation-outcomes", "native-candidate-requests"}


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
    def __init__(self, root, bulk=False):
        self.root = Path(root)
        self.database = sqlite3.connect(self.root.parent / ("." + self.root.name + ".verified.sqlite3"),
                                       isolation_level=None, timeout=30)
        # Publication and mirror verification have separate thread-owned
        # connections. Never retain a writer transaction across hashing/IO.
        self.database.execute("PRAGMA journal_mode=WAL")
        self.database.execute("PRAGMA synchronous=NORMAL")
        self.database.execute("CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, identity TEXT, digest TEXT)")
        self.index = dict((name, (stamp, digest)) for name, stamp, digest in self.database.execute(
            "SELECT path, identity, digest FROM files")) if bulk else None

    def close(self):
        self.database.commit()
        self.database.close()

    def remember(self, path, digest, stamp, *, follow=True):
        current = path.stat(follow_symlinks=follow)
        if not stat.S_ISREG(current.st_mode) or identity(current) != stamp:
            raise ValueError(f"file changed before receipt publication: {path}")
        self.database.execute("INSERT OR REPLACE INTO files VALUES (?, ?, ?)",
                              (str(path.relative_to(self.root)), json.dumps(stamp), digest))
        if self.index is not None:
            self.index[str(path.relative_to(self.root))] = (json.dumps(stamp), digest)

    def digest(self, path, check=lambda: None, advance=lambda size, hashed: None, follow=False,
               *, observed=None, single_pass=False):
        check()
        before = observed if observed is not None else path.stat(follow_symlinks=follow)
        if not stat.S_ISREG(before.st_mode):
            raise ValueError(f"not a regular verified file: {path}")
        stamp = identity(before)
        name = str(path.relative_to(self.root))
        row = self.index.get(name) if self.index is not None else self.database.execute(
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


def names(root, mode):
    pending = [root]
    while pending:
        directory = pending.pop()
        with os.scandir(directory) as scan:
            entries = sorted(scan, key=lambda entry: entry.name)
        for entry in entries:
            path = Path(entry.path)
            if directory == root and mode.startswith("native") and entry.is_dir(follow_symlinks=False) and (
                    entry.name in EXCLUDED or len(entry.name) == 64 and all(c in "0123456789abcdef" for c in entry.name)):
                continue
            if entry.is_symlink():
                if mode == "native":
                    continue
                if mode != "romfs-source" or entry.is_dir():
                    raise ValueError(f"symlink in verified mirror: {path}")
            if entry.is_dir(follow_symlinks=False):
                pending.append(path)
            else:
                yield str(path.relative_to(root))


def snapshot(root, mode, selected=None, check=lambda: None, progress=lambda facts: None):
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    if root.is_symlink():
        raise ValueError("verified root must not be a symlink")
    cache = VerifiedFiles(root, bulk=True)
    parents = Parents(root)
    try:
        paths = sorted(selected) if selected is not None else list(names(root, mode))
        facts = dict(files_done=0, files_total=len(paths), bytes_done=0,
                     bytes_total=sum(parents.target(name).stat(follow_symlinks=mode == "romfs-source").st_size for name in paths), hashed_bytes=0)
        progress(dict(facts))
        def advance(size, hashed):
            facts["bytes_done"] += size
            facts["hashed_bytes"] += size if hashed else 0
            progress(dict(facts))
        result = {}
        for name in paths:
            path = parents.target(name)
            result[name] = cache.digest(path, check, advance, follow=mode == "romfs-source")
            facts["files_done"] += 1
            progress(dict(facts))
        validate(root, result, mode, selected)
        parents.validate(allow_additions=selected is not None)
        return result
    finally:
        cache.close()


def validate(root, records, mode, selected=None):
    parents = Parents(root)
    if selected is None and set(names(root, mode)) != set(records):
        raise ValueError("verified input directory changed during snapshot")
    for name, record in records.items():
        path = parents.target(name)
        if identity(path.stat(follow_symlinks=mode == "romfs-source")) != record["identity"]:
            raise ValueError(f"verified input changed: {path}")
    parents.validate(allow_additions=selected is not None)


def input_manifest(records):
    if isinstance(records, dict):
        entries = records.items()
    elif isinstance(records, list):
        entries = ((record["path"], record) for record in records)
    else:
        raise ValueError("input comparison requires an exact manifest")
    result = {}
    for name, record in entries:
        digest = record.get("sha256")
        if (not isinstance(name, str) or not isinstance(digest, str) or
                len(digest) != 64 or any(c not in "0123456789abcdef" for c in digest)):
            raise ValueError("input comparison requires path/SHA256 records")
        if name in result and result[name] != digest:
            raise ValueError("conflicting input comparison records")
        result[name] = digest
    return result


def compare_inputs(root, records, check=lambda: None, progress=lambda facts: None):
    """Probe only selected names, using this machine's inode receipts, never the sender's."""
    selected = input_manifest(records)
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    parents = Parents(root)
    parents.directory(root)
    # Indexed point lookups deliberately avoid loading unrelated cache receipts.
    cache = VerifiedFiles(root)
    facts = dict(files_done=0, files_total=len(selected), bytes_done=0,
                 bytes_total=0, bytes_total_known=False, hashed_bytes=0)
    result = {}
    missing_directories = set()
    try:
        progress(dict(facts))
        def advance(size, hashed):
            facts["bytes_done"] += size
            facts["hashed_bytes"] += size if hashed else 0
            progress(dict(facts))
        for name in sorted(selected):
            check()
            path = relative_target(root, name)
            observed = None
            if not any(parent in missing_directories for parent in path.parents):
                try:
                    parents.directory(path.parent)
                except FileNotFoundError as error:
                    # Probe an absent directory only once, not once per child.
                    missing_directories.add(Path(error.filename))
                else:
                    try:
                        observed = path.stat(follow_symlinks=False)
                    except FileNotFoundError:
                        pass  # Missing selected files are transfer dependencies.
            if observed is not None:
                result[name] = cache.digest(path, check, advance, observed=observed, single_pass=True)
            facts["files_done"] += 1
            progress(dict(facts))
        parents.validate(allow_additions=True)
        facts["bytes_total"] = facts["bytes_done"]
        facts["bytes_total_known"] = True
        progress(dict(facts))
        return result
    finally:
        cache.close()


def main():
    action, root, mode, manifest = sys.argv[1:5]
    root = Path(root)
    selected = json.loads(Path(manifest).read_text()) if manifest != "-" else None
    streaming = sys.argv[5:] == ["--progress"]
    last = 0
    def progress(facts):
        nonlocal last
        now = time.monotonic()
        if streaming and (now - last >= 0.25 or facts["files_done"] == facts["files_total"]):
            print(json.dumps(dict(kind="verification-progress", **facts)), flush=True)
            last = now
    def emit(records, envelope=False):
        print(json.dumps(dict(kind="snapshot", files=records) if streaming or envelope else records), flush=True)
    if action == "compare-inputs":
        emit(compare_inputs(root, selected, progress=progress), envelope=True)
    elif action == "snapshot-existing":
        root.mkdir(parents=True, exist_ok=True)
        parents = Parents(root)
        def exists(name):
            try:
                return parents.target(name).exists()
            except FileNotFoundError:
                return False
        selected = [name for name in selected if exists(name)]
        parents.validate()
        emit(snapshot(root, mode, selected, progress=progress))
    elif action == "snapshot":
        emit(snapshot(root, mode, selected, progress=progress))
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
