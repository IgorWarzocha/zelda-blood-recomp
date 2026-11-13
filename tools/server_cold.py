"""Live exact requests reuse the run's lease, frozen producer and artifact pipe."""
import os
from pathlib import Path
import selectors
import subprocess
import tempfile

from server_preparation_setup import mirror, prepare
from server_preparation_transport import HEX, atomic_text, relative_path, remote_command, safe_destination


MAX_ARTIFACT = 64 * 1024 * 1024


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
    if (len(args) != 3 or args[0] not in ("1", "2", "4", "8", "16", "32", "64", "128")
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


def cancel_job(session, token):
    session.ssh(remote_command(["python3", session.remote + "/helper.py", "cancel-job",
                                session.remote_root, session.remote, token]))


def execute(session, token, args, size, optimize, cancelled):
    command = remote_command(["python3", session.remote + "/cold.py",
                              session.remote + "/prepare-shaders",
                              session.remote_cache + "/native-source", token, size, optimize, *args])
    pending = bytearray()
    with (session.directory / "live-cold" / (token + ".err")).open("ab", buffering=0) as errors:
        process = session._spawn(session._owned_command(command, cold_token=token), stdin=subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=errors)
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                while True:
                    session._check()
                    if cancelled.exists():
                        # The marker closes registration races; verified group
                        # reaping finishes before any subsequent owned command.
                        cancel_job(session, token)
                        return None
                    if not selector.select(timeout=0.1):
                        continue
                    chunk = os.read(process.stdout.fileno(), 65536)
                    if not chunk:
                        break
                    pending.extend(chunk)
                    if len(pending) > 65536:
                        cancel_job(session, token)
                        raise ValueError("oversize cold producer reply")
            while process.poll() is None:
                session._check()
                if cancelled.exists():
                    cancel_job(session, token)
                    return None
                session.stop.wait(0.05)
            reply = pending.decode("ascii")
            if reply.startswith("failed\t"):
                detail = reply.removeprefix("failed\t").strip()
                if not detail or len(detail) % 2 or any(char not in "0123456789abcdef" for char in detail):
                    raise ValueError("invalid cold producer failure")
                return "failed\t" + detail + "\n"
            parts = reply.rstrip("\n").split("\t")
            if process.returncode or len(parts) != 3 or parts[0] != "artifact" or any(
                    not HEX.fullmatch(value) for value in parts[1:]):
                raise ValueError(f"invalid cold producer outcome; exit={process.returncode}")
            fingerprint, key = parts[1:]
            install(session, key)
            return "artifact\t" + fingerprint + "\n"
        finally:
            process.stdout.close()
            session._reap(process)


def install(session, key):
    relative = relative_path(f"native-artifacts/{key}.spv-cache")
    target = safe_destination(session.source_root, relative)
    target.parent.mkdir(parents=True, exist_ok=True)
    # Fetch directly to a same-filesystem temporary. The Rust consumer validates
    # complete source/spec/policy identity and fingerprint before installing it.
    with tempfile.TemporaryDirectory(prefix=".cold-", dir=target.parent) as temporary:
        staged = Path(temporary) / "artifact"
        session.fetch_file(relative, staged, max_bytes=MAX_ARTIFACT)
        with staged.open("rb") as content:
            os.fsync(content.fileno())
        session._check()
        os.replace(staged, target)


def serve(session, request):
    directory = session.directory / "live-cold"
    directory.mkdir(exist_ok=True)
    seen = set()
    started = completed = failed = 0
    while True:
        session._check()
        for path in sorted(directory.glob("*.request")):
            session._check()
            token = path.stem
            if token in seen:
                continue
            if not HEX.fullmatch(token):
                raise ValueError("invalid cold request token")
            seen.add(token)
            cancelled = directory / (token + ".cancelled")
            if cancelled.exists():
                continue
            outcome = directory / (token + ".outcome")
            try:
                args, size, files = parse(path, session.source_root)
                session._status("live-bootstrap" if session.remote is None else "live-mirroring",
                                live_token=token, live_started=started, live_completed=completed,
                                live_failed=failed, meaning="preparing exact inputs; worker not started")
                if session.remote is None:
                    prepare(session, request, live_only=True)
                if cancelled.exists():
                    continue
                manifest = directory / (token + ".files")
                atomic_text(manifest, "".join(name + "\n" for name in files))
                session._status("live-mirroring", meaning="selected exact inputs only; worker not started")
                mirror(session, ["-rt", "--checksum", "--no-links", "--files-from=" + str(manifest),
                                 str(session.source_root) + "/",
                                 session.server + ":" + session.remote_cache + "/native-source/"])
                if cancelled.exists():
                    continue
                started += 1
                session._status("live-cold", live_started=started,
                                meaning="owned exact worker emission/optimization; no completed artifact yet")
                result = execute(session, token, args, size, request["optimize"], cancelled)
                if result is not None and not cancelled.exists():
                    atomic_text(outcome, result)
                    if result.startswith("artifact\t"):
                        completed += 1
                    else:
                        failed += 1
                session._status("live-ready", live_completed=completed, live_failed=failed,
                                meaning="waiting for exact requests; completed counts are transported artifacts")
            except Exception as error:
                if not session.stop.is_set() and not (session.directory / "cancelled").exists():
                    detail = str(error) or type(error).__name__
                    atomic_text(outcome, "failed\t" + detail.encode()[:8192].hex() + "\n")
                raise
        session.stop.wait(0.05)
