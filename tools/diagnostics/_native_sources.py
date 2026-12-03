"""Provenance records written by shader/src/{native,ampere,archive}."""

from contextlib import closing
from hashlib import sha256
import json
import sqlite3
import struct


def _checked(path, magic):
    return _checked_bytes(path, path.read_bytes(), magic)


def _checked_bytes(path, data, magic):
    body, digest = data[:-32], data[-32:]
    if not body.startswith(magic) or sha256(body).digest() != digest:
        raise ValueError(f"{path}: invalid header or checksum")
    return body


def observed_graphics(receipt):
    rows = json.loads(receipt.read_text())["requests"]
    return sorted({row["source"] for row in rows if row["kind"] == "graphics"})


def source_link(root, observed):
    identity = bytes.fromhex(observed)
    if len(identity) != 32 or identity.hex() != observed:
        raise ValueError(f"invalid observed source identity: {observed!r}")
    path = root / "native-direct" / f"{observed}.origin"
    data = _checked(path, b"TKNDIR02")
    if len(data) != 104 or data[8:40] != identity:
        raise ValueError(f"{path}: invalid observed source link")
    task = data[72:104]
    return data[40:72].hex(), task.hex() if any(task) else None


def original_source(root, original):
    identity = bytes.fromhex(original)
    if len(identity) != 32 or identity.hex() != original:
        raise ValueError(f"invalid original source identity: {original!r}")
    path = root / "originals" / f"{original}.source"
    database = root / "archive-sources.sqlite"
    row = None
    if database.is_file():
        with closing(sqlite3.connect(f"{database.resolve().as_uri()}?mode=ro", uri=True)) as db:
            row = db.execute(
                "SELECT CASE WHEN length(payload) BETWEEN 104 AND 67108864 THEN payload END "
                "FROM originals WHERE digest=?", (identity,)
            ).fetchone()
    if row is None:
        data = _checked(path, b"TKNOR001")
    else:
        path = f"{database}:{original}"
        if not isinstance(row[0], bytes):
            raise ValueError(f"{path}: invalid original source extent")
        data = _checked_bytes(path, row[0], b"TKNOR001")
    if len(data) < 72 or data[8:40] != identity:
        raise ValueError(f"{path}: invalid original source header")
    ctl_len, code_len, task_len, task_id = struct.unpack_from("<4Q", data, 40)
    code, task = 72 + ctl_len, 72 + ctl_len + code_len
    if (task + task_len != len(data) or ctl_len < 0xB7 or code_len < 16
            or (task_len != 0 and task_len < 0x5E) or bool(task_len) != bool(task_id)):
        raise ValueError(f"{path}: invalid original source extents")
    control = data[72:code]
    if struct.unpack_from("<2I", control) != (0x98761234, 0xC9):
        raise ValueError(f"{path}: invalid native control")
    return control, data[code:task], task_id or None


def inventory_programs(path):
    """Yield static archive program names and (stage kind, original ID) pairs."""
    data = _checked(path, (b"TKASI001", b"TKASI002"))
    with_assignments = data.startswith(b"TKASI002")
    count = struct.unpack_from("<I", data, 8)[0]
    at = 12
    for _ in range(count):
        size = struct.unpack_from("<I", data, at)[0]
        at += 4
        name = data[at:at + size].decode()
        at += size
        if with_assignments:
            flags = struct.unpack_from("<I", data, at)[0]
            if flags not in (0, 1):
                raise ValueError(f"{path}: invalid program assignment flags {flags}")
            at += 4
        entries = struct.unpack_from("<I", data, at)[0]
        at += 4
        if entries > 8 or at + entries * 36 > len(data):
            raise ValueError(f"{path}: invalid program stage extent")
        stages = []
        for _ in range(entries):
            kind = struct.unpack_from("<I", data, at)[0]
            if kind > 7:
                raise ValueError(f"{path}: invalid stage kind {kind}")
            stages.append((kind, data[at + 4:at + 36].hex()))
            at += 36
        yield name, stages
    if at != len(data):
        raise ValueError(f"{path}: trailing program data")
