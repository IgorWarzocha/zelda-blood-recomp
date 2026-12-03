#!/usr/bin/env python3
"""Dry-run or remove attributed products of an explicitly retired native compiler."""
import argparse
from collections import defaultdict
from contextlib import closing, nullcontext
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat

from server_preparation_transport import (
    HEX, NATIVE_PRODUCTS, product_locator, product_payload, revoke_archive_stage_pass,
    safe_destination,
)


ARTIFACT = re.compile(r"native-artifacts/([a-f0-9]{64}\.spv-cache)\Z")
WORK = re.compile(r"[a-f0-9]{64}-[01]-(?:(?:native|legacy)-)?\d+(?:-[01]){4}(?:-[01]-[0-3])?\Z")
ARTIFACT_FORMATS = {b"TKNSPV01", b"TKNSPV02", b"TKNSPV03"}


def retired_artifacts(root, compiler, ledger):
    outcomes = safe_destination(root, Path("native-preparation-outcomes") / compiler)
    keys = defaultdict(set)
    journals = []

    def record(row):
        if row["kind"] != "job":
            raise ValueError("expected an offline job receipt")
        for item in row["files"]:
            match = ARTIFACT.fullmatch(item["path"])
            if match:
                digest = item["sha256"]
                if not HEX.fullmatch(digest):
                    raise ValueError("invalid artifact digest in job receipt")
                keys[match[1]].add(digest)

    if outcomes.exists():
        for work in outcomes.iterdir():
            if work.is_symlink() or not work.is_dir() or not WORK.fullmatch(work.name):
                raise ValueError(f"unexpected job journal: {work}")
            for path in work.iterdir():
                status = regular(path)
                if status.st_size > 1024**2:
                    raise ValueError(f"oversized job receipt: {path}")
                row = json.loads(path.read_bytes())
                if path.name != f"{row['index']}.json":
                    raise ValueError(f"job receipt index mismatch: {path}")
                record(row)
                journals.append((path, status))
    if ledger is not None:
        report = json.loads((ledger / "result.json").read_bytes())
        if (report["compiler"] != compiler or not report["producer_completed"]
                or not report["lease_released"]
                or Path(report["source_root"]).resolve() != root):
            raise ValueError("completed producer receipt does not qualify this compiler and cache")
        indices = set()
        with (ledger / "shader-server/producer.jsonl").open() as events:
            for line in events:
                row = json.loads(line)
                if row["kind"] == "inventory" and row["compiler"] != compiler:
                    raise ValueError("producer journal compiler mismatch")
                if row["kind"] == "job":
                    index = row["index"]
                    if index in indices or not 0 <= index < report["completed_jobs"]:
                        raise ValueError("unexpected producer job index")
                    indices.add(index)
                    record(row)
        if len(indices) != report["completed_jobs"]:
            raise ValueError("producer ledger is incomplete")
    return keys, journals


def regular(path):
    status = path.lstat()
    if not stat.S_ISREG(status.st_mode):
        raise ValueError(f"not a regular cache file: {path}")
    return status


def coverage(root, compiler):
    directory = safe_destination(root, Path("native-offline-coverage") / compiler)
    if not directory.exists():
        return
    for entry in directory.iterdir():
        if entry.is_symlink() or (entry.is_dir() and not HEX.fullmatch(entry.name)):
            raise ValueError(f"unexpected coverage layout: {entry}")
        files = entry.iterdir() if entry.is_dir() else (entry,)
        for path in files:
            status = regular(path)
            if path.suffix != ".json" or not HEX.fullmatch(path.stem):
                raise ValueError(f"unexpected coverage file: {path}")
            work = entry.name if entry.is_dir() else path.stem
            with path.open("rb") as source:
                header = source.read(4096)
                for key, value in (("compiler", compiler), ("work", work)):
                    if not re.search(fr'"{key}"\s*:\s*"{value}"'.encode(), header):
                        raise ValueError(f"coverage identity mismatch: {path}")
            yield path, status


def prune(args):
    profile = args.profile.resolve()
    lease_path = profile / "native-profile.lock"
    flags = os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW
    with (os.fdopen(os.open(lease_path, flags, 0o600), "r+b") if args.apply
          else nullcontext()) as lease:
        if lease is not None:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise ValueError("gameplay or preparation already owns the selected profile") from error
        prune_locked(args, profile)


def compact_artifacts(root, keys, apply):
    db = safe_destination(root, Path(NATIVE_PRODUCTS))
    if not db.is_file():
        return 0
    count = size = unproved = 0
    uri = f"{db.as_uri()}?mode={'rw' if apply else 'ro'}"
    with closing(sqlite3.connect(uri, uri=True, timeout=30)) as connection, connection:
        if apply:
            connection.execute("BEGIN IMMEDIATE")
        for name, digests in keys.items():
            locator = product_locator(f"native-artifacts/{name}")
            data = product_payload(connection, locator)
            if data is None:
                continue
            kind, digest, _ = locator
            if (data[:8] not in ARTIFACT_FORMATS or data[8:40] != digest
                    or hashlib.sha256(data).hexdigest() not in digests):
                unproved += 1
                continue
            if apply:
                if count == 0:
                    revoke_archive_stage_pass(root)
                connection.execute("DELETE FROM products WHERE kind=? AND digest=?", (kind, digest))
            count += 1
            size += len(data)
    print(f"{'Removed' if apply else 'Would remove'} {count} keyed artifacts; "
          f"{size:,} payload bytes, without shrinking the database")
    return unproved


def prune_locked(args, profile):
    cache = safe_destination(profile, Path("shader-cache"))
    root = safe_destination(cache, Path("native-source"))
    target = safe_destination(cache, Path("native-preparation-target.tsv"))
    target_fields = dict(line.split("\t", 1) for line in target.read_text().splitlines())
    if Path(target_fields["source_root"]).resolve() != root:
        raise ValueError("active preparation request belongs to another cache")
    active = target_fields["compiler"]
    if not HEX.fullmatch(active) or any(not HEX.fullmatch(x) for x in
                                      (args.retired_compiler, *args.keep_compiler)):
        raise ValueError("specify complete compiler identities")
    if args.retired_compiler in (active, *args.keep_compiler):
        raise ValueError("refusing to prune an active or explicitly retained compiler")
    keys, journals = retired_artifacts(root, args.retired_compiler, args.completed_run)
    artifacts = []
    unproved = 0
    for name, digests in keys.items():
        path = safe_destination(root, Path("native-artifacts") / name)
        try:
            status = regular(path)
        except FileNotFoundError:
            continue
        with path.open("rb") as f:
            header = f.read(40)
            f.seek(0)
            checked = (header[:8] in ARTIFACT_FORMATS and header[8:40].hex() == path.stem
                       and hashlib.file_digest(f, "sha256").hexdigest() in digests)
        if checked:
            artifacts.append((path, status))
        else:
            unproved += 1
    reports = list(coverage(root, args.retired_compiler))
    unproved += compact_artifacts(root, keys, args.apply)
    if args.apply and artifacts:
        revoke_archive_stage_pass(root)
    for label, files in (("artifacts", artifacts), ("coverage", reports), ("job receipts", journals)):
        if args.apply:
            for path, before in files:
                after = regular(path)
                if (before.st_ino, before.st_ctime_ns) != (after.st_ino, after.st_ctime_ns):
                    raise ValueError(f"cache changed during prune: {path}")
                path.unlink()
        blocks = sum(s.st_blocks * 512 for _, s in files if s.st_nlink == 1)
        print(f"{'Removed' if args.apply else 'Would remove'} {len(files)} {label}; {blocks:,} allocated bytes")
    print(f"Preserved {unproved} receipt-named artifacts without matching content, all unowned keys, and driver caches")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path, help="profile containing shader-cache; stop its game and producers first")
    parser.add_argument("retired_compiler", help="full ID to retire")
    parser.add_argument("--keep-compiler", action="append", default=[], help="protect a comparison compiler")
    parser.add_argument("--completed-run", type=Path, help="completed offline run for server-owned jobs")
    parser.add_argument("--apply", action="store_true", help="delete matched files instead of just reporting them")
    try:
        prune(parser.parse_args())
    except (OSError, ValueError, KeyError, sqlite3.Error) as error:
        parser.exit(1, f"prune-shader-generation: {error}\n")
