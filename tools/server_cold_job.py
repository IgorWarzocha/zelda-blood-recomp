"""Nonblocking exact compilation; one session owner consumes artifact frames."""
import os
from pathlib import Path
import subprocess
import tempfile

from server_preparation_transport import HEX, relative_path, remote_command, safe_destination


MAX_ARTIFACT = 64 * 1024 * 1024


def cancel_job(session, token):
    session.ssh(remote_command(["python3", session.remote + "/helper.py", "cancel-job",
                                session.remote_root, session.remote, token]))


def install(session, key):
    relative = relative_path(f"native-artifacts/{key}.spv-cache")
    target = safe_destination(session.source_root, relative)
    target.parent.mkdir(parents=True, exist_ok=True)
    # Only the serve loop reads the lease pipe. Concurrent compilers cannot
    # interleave a file header or its bytes with another artifact's response.
    with tempfile.TemporaryDirectory(prefix=".cold-", dir=target.parent) as temporary:
        staged = Path(temporary) / "artifact"
        session.fetch_file(relative, staged, max_bytes=MAX_ARTIFACT)
        with staged.open("rb") as content:
            os.fsync(content.fileno())
        session._check()
        os.replace(staged, target)


class Job:
    def __init__(self, session, token, args, size, optimize):
        self.session = session
        self.token = token
        self.cancelled = session.directory / "live-cold" / (token + ".cancelled")
        self.pending = bytearray()
        self.eof = False
        self.process = None
        self.errors = (session.directory / "live-cold" / (token + ".err")).open("ab", buffering=0)
        command = remote_command(["python3", session.remote + "/cold.py",
                                  session.remote + "/prepare-shaders",
                                  session.remote_cache + "/native-source", token, size, optimize, *args])
        try:
            self.process = session._spawn(session._owned_command(command, cold_token=token),
                                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=self.errors)
            os.set_blocking(self.process.stdout.fileno(), False)
        except BaseException:
            self.close()
            raise

    def poll(self):
        if self.cancelled.exists():
            cancel_job(self.session, self.token)
            return True, None
        while not self.eof:
            try:
                chunk = os.read(self.process.stdout.fileno(), 65536)
            except BlockingIOError:
                break
            if not chunk:
                self.eof = True
                break
            self.pending.extend(chunk)
            if len(self.pending) > 65536:
                raise ValueError("oversize cold producer reply")
        if not self.eof or self.process.poll() is None:
            return False, None
        reply = self.pending.decode("ascii")
        if reply.startswith("failed\t"):
            detail = reply.removeprefix("failed\t").strip()
            if not detail or len(detail) % 2 or any(char not in "0123456789abcdef" for char in detail):
                raise ValueError("invalid cold producer failure")
            return True, "failed\t" + detail + "\n"
        parts = reply.rstrip("\n").split("\t")
        if self.process.returncode or len(parts) != 3 or parts[0] != "artifact" or any(
                not HEX.fullmatch(value) for value in parts[1:]):
            raise ValueError(f"invalid cold producer outcome; exit={self.process.returncode}")
        fingerprint, key = parts[1:]
        install(self.session, key)
        return True, "artifact\t" + fingerprint + "\n"

    def close(self):
        if self.process is not None:
            self.process.stdout.close()
            self.session._reap(self.process)
            self.process = None
        self.errors.close()
