"""Captured CPU-only benchmark transport, never attached to a running game."""

from server_preparation_setup import mirror
from server_preparation_transport import HEX, atomic_text, relative_path, safe_destination
from server_cold_job import Job, MAX_ARTIFACT


def parse(path, root):
    if path.is_symlink():
        raise ValueError("symlink cold request")
    with path.open("rb") as stream:
        raw = stream.read(65537)
    if len(raw) > 65536:
        raise ValueError("oversize cold request")
    fields, files = {}, []
    for line in raw.decode("utf-8").splitlines():
        key, value = line.split("\t", 1)
        if key == "file":
            files.append(value)
        elif key in fields:
            raise ValueError("duplicate cold request field")
        else:
            fields[key] = value
    if set(fields) != {"root", "args", "bytes"} or fields["root"] != str(root):
        raise ValueError("cold request source root/fields differ from session")
    args = fields["args"].split("\t")
    if (len(args) != 5 or args[0] not in ("1", "2", "4", "8", "16", "32", "64", "128")
            or any(value not in ("0", "1") for value in args[1:])):
        raise ValueError("invalid cold request target")
    size = fields["bytes"]
    if not size.isascii() or not size.isdigit() or not 0 < int(size) <= MAX_ARTIFACT:
        raise ValueError("invalid cold request source size")
    if not 1 <= len(files) <= 32 or len(set(files)) != len(files):
        raise ValueError("invalid cold request file manifest")
    total = 0
    for name in files:
        relative = relative_path(name)
        suffixes = {"native-direct": ".origin", "originals": ".source",
                    "native-cold-requests": ".request"}
        if (len(relative.parts) != 2 or relative.parts[0] not in suffixes
                or relative.suffix != suffixes[relative.parts[0]] or not HEX.fullmatch(relative.stem)):
            raise ValueError("unexpected cold request input path")
        source = safe_destination(root, relative)
        if not source.is_file():
            raise ValueError("cold request input is not a regular file")
        total += source.stat().st_size
        if total > MAX_ARTIFACT:
            raise ValueError("cold request inputs exceed bound")
    if f"native-cold-requests/{path.stem}.request" not in files:
        raise ValueError("cold request lacks its exact input record")
    return args, size, files


def publish_failure(session, directory, token, error):
    if not session.stop.is_set() and not (session.directory / "cancelled").exists():
        detail = str(error) or type(error).__name__
        atomic_text(directory / (token + ".outcome"), "failed\t" + detail.encode()[:8192].hex() + "\n")


def serve(session, request):
    if request["optimize"] != "1":
        raise ValueError("cold preparation requires optimize=1; unoptimized requests are no longer supported")
    if session.remote is None or session.lease is None:
        raise RuntimeError("exact cold service requires the prepared session lease")
    directory = session.directory / "live-cold"
    directory.mkdir(exist_ok=True)
    workers = max(1, min(session.cold_workers, session.remote_cpus * session.cpu_limit // 100))
    seen, active = set(), {}
    started = completed = failed = 0
    try:
        while True:
            session._check()
            changed = False
            for token, job in list(active.items()):
                try:
                    done, result = job.poll()
                    if not done:
                        continue
                    if result is not None and not job.cancelled.exists():
                        atomic_text(directory / (token + ".outcome"), result)
                        if result.startswith("artifact\t"):
                            completed += 1
                        else:
                            failed += 1
                    job.close()
                    del active[token]
                    changed = True
                except Exception as error:
                    publish_failure(session, directory, token, error)
                    raise
            candidates, files = [], set()
            for path in sorted(directory.glob("*.request")):
                if len(active) + len(candidates) >= workers:
                    break
                token = path.stem
                if token in seen:
                    continue
                if not HEX.fullmatch(token):
                    raise ValueError("invalid cold request token")
                seen.add(token)
                if (directory / (token + ".cancelled")).exists():
                    continue
                try:
                    args, size, inputs = parse(path, session.source_root)
                    candidates.append((token, args, size))
                    files.update(inputs)
                    atomic_text(directory / (token + ".files"), "".join(name + "\n" for name in inputs))
                except Exception as error:
                    publish_failure(session, directory, token, error)
                    raise
            if candidates:
                try:
                    # Concurrent requests often share their original sources.
                    # One exact union pays one rsync setup and checksum pass.
                    manifest = directory / "pending.files"
                    atomic_text(manifest, "".join(name + "\n" for name in sorted(files)))
                    session._status("live-mirroring", live_active=len(active), live_workers=workers,
                                    meaning="selected exact inputs; independent workers continue")
                    mirror(session, ["-rt", "--checksum", "--no-links", "--files-from=" + str(manifest),
                                     str(session.source_root) + "/",
                                     session.server + ":" + session.remote_cache + "/native-source/"])
                    for token, args, size in candidates:
                        session._check()
                        if (directory / (token + ".cancelled")).exists():
                            continue
                        active[token] = Job(session, token, args, size)
                        started += 1
                    changed = True
                except Exception as error:
                    for token, _, _ in candidates:
                        publish_failure(session, directory, token, error)
                    raise
            if changed:
                session._status("live-cold" if active else "live-ready", live_started=started,
                                live_completed=completed, live_failed=failed, live_active=len(active),
                                live_workers=workers,
                                meaning="bounded exact workers; completed counts are transported artifacts")
            session.stop.wait(0.01 if active else 0.05)
    finally:
        # Reap every registered remote group, including a start whose local
        # constructor failed, before abandoning its SSH process or the lease.
        session._cancel_remote()
        for job in active.values():
            job.close()
