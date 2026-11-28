"""Record loaded executable owners at the actual sampling edge, not perf attach."""
from pathlib import Path
import json
import hashlib
import subprocess
import os
import struct
import time


def program_headers(read):
    header = read(0, 64)
    if header[:4] != b"\x7fELF" or header[4] not in (1, 2) or header[5] not in (1, 2):
        return None, []
    endian = "<" if header[5] == 1 else ">"
    wide = header[4] == 2
    phoff = struct.unpack_from(endian + ("Q" if wide else "I"), header, 32 if wide else 28)[0]
    stride, count = struct.unpack_from(endian + "HH", header, 54 if wide else 42)
    if stride < (56 if wide else 32) or stride > 4096 or count > 1024:
        raise ValueError("ELF program headers exceed diagnostic bound")
    entries = []
    for index in range(count):
        entry = read(phoff + index * stride, stride)
        kind = struct.unpack_from(endian + "I", entry)[0]
        offset, address = struct.unpack_from(endian + ("QQ" if wide else "II"), entry, 8 if wide else 4)
        size = struct.unpack_from(endian + ("Q" if wide else "I"), entry, 32 if wide else 16)[0]
        entries.append((kind, offset, address, size))
    return endian, entries


def note_build_id(notes, endian):
    at = 0
    while at + 12 <= len(notes):
        names, data, kind = struct.unpack_from(endian + "III", notes, at)
        at += 12
        name_end = at + names
        value_at = (name_end + 3) & ~3
        value_end = value_at + data
        if value_end > len(notes):
            raise ValueError("truncated ELF note")
        if kind == 3 and notes[at:name_end].rstrip(b"\0") == b"GNU":
            return notes[value_at:value_end].hex()
        at = (value_end + 3) & ~3
    return None


def build_id(read, memory_base=None):
    endian, entries = program_headers(read)
    bias = 0
    if memory_base is not None:
        first = next((address for kind, offset, address, _ in entries if kind == 1 and offset == 0), None)
        if first is None:
            raise ValueError("loaded ELF has no initial PT_LOAD")
        bias = memory_base - first
    for kind, offset, address, size in entries:
        if kind != 4:
            continue
        if size > 8 * 1024 * 1024:
            raise ValueError("ELF note segment exceeds diagnostic bound")
        offset = offset if memory_base is None else bias + address - memory_base
        if value := note_build_id(read(offset, size), endian):
            return value
    return None


def executable_owners(maps, proc, only_path=None):
    groups = {}
    for line in maps.splitlines():
        address, permissions, offset, device, inode, *names = line.split(maxsplit=5)
        start, end = (int(value, 16) for value in address.split("-"))
        path = names[0] if names else None
        if only_path is not None and path != only_path:
            continue
        row = dict(start=start, end=end, permissions=permissions, file_offset=int(offset, 16),
                   device=device, inode=int(inode), path=path)
        groups.setdefault((device, int(inode), path), []).append(row)
    owners = []
    try:
        memory = os.open(proc / "mem", os.O_RDONLY)
        memory_error = None
    except OSError as error:
        memory, memory_error = None, str(error)
    try:
        for (_, inode, path), rows in groups.items():
            executable = [row for row in rows if "x" in row["permissions"]]
            if not executable:
                continue
            identity = {}
            if path and path.startswith("/"):
                try:
                    # Read through the target namespace. The candidate file ID
                    # is kept separate from the loaded ID until corroborated.
                    with (proc / "root" / path.lstrip("/")).open("rb") as source:
                        before = os.fstat(source.fileno())
                        if before.st_ino != inode:
                            raise ValueError("mapped inode differs from target path")
                        candidate = build_id(lambda at, size: os.pread(source.fileno(), size, at))
                        after = os.fstat(source.fileno())
                        stamp = lambda stat: (stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns, stat.st_ctime_ns)
                        if stamp(before) != stamp(after):
                            raise ValueError("file changed while reading identity")
                        identity.update(file_build_id=candidate, file_device=before.st_dev,
                                        size=before.st_size, mtime_ns=before.st_mtime_ns,
                                        ctime_ns=before.st_ctime_ns)
                except (OSError, ValueError, struct.error) as error:
                    identity["file_identity_error"] = str(error)
            else:
                identity["kind"] = "kernel-helper" if path else "anonymous-executable"
            # /proc/maps uses the superblock device; stat may use a per-Btrfs
            # subvolume device. Read bounded ELF notes from the actual mapping
            # instead of treating that mismatch as a different loaded DSO.
            bases = [row["start"] for row in rows if row["file_offset"] == 0 and "r" in row["permissions"]]
            if memory is not None and bases:
                base = min(bases)
                def read(at, size):
                    address = base + at
                    if not any("r" in row["permissions"] and row["start"] <= address
                               and address + size <= row["end"] for row in rows):
                        raise ValueError("ELF metadata lies outside the captured readable owner")
                    return os.pread(memory, size, address)
                try:
                    identity["build_id"] = build_id(read, base)
                    identity["identity_source"] = "loaded-elf-notes"
                    if identity.get("file_build_id") is not None:
                        identity["file_matches_loaded"] = identity["file_build_id"] == identity["build_id"]
                except (OSError, ValueError, struct.error) as error:
                    identity["loaded_identity_error"] = str(error)
            else:
                identity["loaded_identity_error"] = memory_error or "no readable ELF base in captured owner"
            for row in executable:
                owners.append(dict(row, **identity))
    finally:
        if memory is not None:
            os.close(memory)
    return owners


def capture_threads(proc):
    # Disabled perf does not promise COMM updates for already existing workers.
    # Retain names and CPU eligibility at the same bounded edge as the mappings.
    result = dict(before_ns=time.monotonic_ns(), threads=[])
    tasks = proc / "task"
    try:
        tids = sorted(int(path.name) for path in tasks.iterdir() if path.name.isdecimal())
        for tid in tids:
            task = tasks / str(tid)
            row = dict(tid=tid, before_ns=time.monotonic_ns())
            try:
                before = (task / "stat").read_text().rsplit(")", 1)[1].split()
                status = dict(line.split(":", 1) for line in
                              (task / "status").read_text().splitlines() if ":" in line)
                row.update(name=(task / "comm").read_text().rstrip("\n"),
                           process_id=int(status["Tgid"]), parent_process_id=int(status["PPid"]),
                           start_ticks=int(before[19]), state=before[0],
                           user_ticks=int(before[11]), system_ticks=int(before[12]),
                           last_processor=int(before[36]),
                           allowed_cpus=status["Cpus_allowed_list"].strip())
                after = (task / "stat").read_text().rsplit(")", 1)[1].split()
                if before[19] != after[19]:
                    raise ValueError("thread incarnation changed during identity capture")
                row["status"] = "captured"
            except (OSError, ValueError, IndexError, KeyError) as error:
                row.update(status="unavailable", error=str(error))
            row["after_ns"] = time.monotonic_ns()
            result["threads"].append(row)
        remaining = sorted(int(path.name) for path in tasks.iterdir() if path.name.isdecimal())
        result.update(status="captured", threads_changed_during_capture=tids != remaining)
    except OSError as error:
        result.update(status="unavailable", error=str(error))
    result["after_ns"] = time.monotonic_ns()
    return result


def capture(pid, output, only_path=None):
    record = dict(pid=pid, clock="CLOCK_MONOTONIC", before_ns=time.monotonic_ns(),
                  owner_scope=only_path)
    proc = Path("/proc") / str(pid)
    try:
        before = (proc / "stat").read_text().rsplit(")", 1)[1].split()[19]
        maps = (proc / "maps").read_text()
        record.update(process_start_ticks=int(before), maps=maps,
                      executable_owners=executable_owners(maps, proc, only_path),
                      thread_snapshot=capture_threads(proc))
        after = (proc / "stat").read_text().rsplit(")", 1)[1].split()[19]
        if before != after:
            raise ValueError("process incarnation changed during map capture")
        remaining = (proc / "maps").read_text().splitlines()
        record["maps_changed_during_capture"] = maps.splitlines() != remaining
        record["status"] = "captured"
    except (OSError, ValueError) as error:
        record.update(status="failed", error=str(error))
    record["after_ns"] = time.monotonic_ns()
    path = Path(output) / "maps-at-trigger-private.json"
    path.write_text(json.dumps(record, indent=2) + "\n")
    return dict(path=str(path), status=record["status"], before_ns=record["before_ns"], after_ns=record["after_ns"])


ELF_CACHE_KEEP = 3


def _prune_elf_cache(cache_dir, keep_name):
    entries = []
    for path in cache_dir.iterdir():
        if not path.is_file() or path.name.startswith(".") or path.name == keep_name:
            continue
        try:
            entries.append((path.stat().st_mtime_ns, path))
        except OSError:
            continue
    entries.sort(reverse=True)
    for _, old in entries[max(0, ELF_CACHE_KEEP - 1):]:
        try:
            old.unlink(missing_ok=True)
        except OSError:
            pass


def snapshot_host(proc, output, expected_sha256):
    """Keep the live ELF owner in a bounded shared cache without per-run copies."""
    output = Path(output)
    snapshot = output / "host-elf-private"
    diagnostics_root = output.resolve().parents[1] if output.name == "cpu-profile-private" else output.resolve().parent
    cache_dir = diagnostics_root / ".elf-cache"
    receipt = dict(path=str(snapshot), expected_sha256=expected_sha256,
                   before_ns=time.monotonic_ns())
    try:
        exe = proc / "exe"
        receipt["loaded_path"] = str(exe.resolve(strict=True))
        with exe.open("rb") as source:
            live_sha = hashlib.file_digest(source, "sha256").hexdigest()
        cache_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        cached = cache_dir / live_sha
        sha = None
        if cached.is_file():
            with cached.open("rb") as source:
                existing_sha = hashlib.file_digest(source, "sha256").hexdigest()
            if existing_sha == live_sha:
                sha = existing_sha
                os.utime(cached, None)
            else:
                cached.unlink(missing_ok=True)
        if sha is None:
            staging = cache_dir / f".staging-{os.getpid()}-{time.monotonic_ns()}"
            try:
                subprocess.run(["cp", "--reflink=auto", "--", str(exe), str(staging)],
                               check=True, timeout=30, capture_output=True)
                with staging.open("rb") as source:
                    sha = hashlib.file_digest(source, "sha256").hexdigest()
                cached = cache_dir / sha
                os.chmod(staging, 0o700)
                staging.replace(cached)
                os.utime(cached, None)
            finally:
                staging.unlink(missing_ok=True)
        _prune_elf_cache(cache_dir, cached.name)
        snapshot.unlink(missing_ok=True)
        try:
            os.link(cached, snapshot)
            link_kind = "hardlink"
        except OSError:
            os.symlink(cached, snapshot)
            link_kind = "symlink"
        receipt["cache_path"] = str(cached)
        receipt["link_kind"] = link_kind
        receipt["sha256"] = sha
        receipt["status"] = ("matched" if sha == live_sha == expected_sha256
                             else "identity-mismatch; not an accepted decoder source")
    except (OSError, subprocess.SubprocessError) as error:
        receipt.update(status="unavailable", error=str(error))
    receipt["after_ns"] = time.monotonic_ns()
    return receipt
