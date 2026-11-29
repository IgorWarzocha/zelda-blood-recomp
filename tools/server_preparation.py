"""Offline CPU preparation, joined and released before any game launch."""
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import signal
import subprocess
import tempfile
import threading
import time
import uuid

from server_preparation_transport import (
    HEX, atomic_text, parse_request, publish_header, remote_command,
)
from server_preparation_setup import capped_command, mirror
from offline_preparation_progress import phase_meaning
import cpu_envelope


class Cancelled(Exception):
    pass


class SetupObsolete(Exception):
    """The desktop exhausted the plan before the server acquired any work."""


class Session:
    def __init__(self, root, out, server, expected_compiler_id, *,
                 cpu_limit=75, cold_workers=10, producer_revision=None,
                 desktop_only=False, cpu_executable=None):
        self.root = Path(root).resolve()
        self.directory = Path(out).resolve() / "shader-server"
        self.server = server
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.@-]*", server):
            raise ValueError("shader server must be an SSH host alias")
        if expected_compiler_id is not None and not HEX.fullmatch(expected_compiler_id):
            raise ValueError("invalid expected compiler identity")
        self.expected = expected_compiler_id
        if producer_revision is not None and not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", producer_revision):
            raise ValueError("producer revision must be a complete committed object ID")
        self.producer_revision = producer_revision
        self.desktop_only = desktop_only
        self.build_cpu_executable = cpu_executable is None and producer_revision is None
        self.cpu_executable = Path(cpu_executable or self.root / "target/release/prepare-shaders").resolve()
        self.pipeline = None
        self.node_reports = {}
        if type(cpu_limit) not in (int, float) or not 1 <= cpu_limit <= 100 or cpu_limit != int(cpu_limit):
            raise ValueError("CPU limit must be an integer percentage from 1 to 100")
        cpu_limit = int(cpu_limit)
        self.cpu_limit = cpu_limit
        if type(cold_workers) is not int or not 1 <= cold_workers <= 32:
            raise ValueError("cold workers must be an integer from 1 to 32")
        self.cold_workers = cold_workers
        self.token = uuid.uuid4().hex
        self.remote_slice = cpu_envelope.child_slice("shader", self.token)
        self.progress = dict(version=1, server=server, cpu_limit=cpu_limit, policy="selected-batches")
        self.progress["placement"] = "desktop-only" if desktop_only else "desktop-and-server-offline"
        self.progress_at = 0
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.status_lock = threading.RLock()
        self.cancel_lock = threading.Lock()
        self.remote_cancelled = False
        self.processes = set()
        self.error = None
        self.cleanup_error = None
        self.lease_released = False
        self.thread = None
        self.remote = None
        self.remote_cache = None
        self.remote_cpus = 1
        self.remote_root = "/home/igorw/Work/zelda-rust/build/native-server-preparation"
        self.lease = None
        self.lease_buffer = bytearray()
        self.source_root = None
        self.completed = False
        self.closed = False
        self.ssh_directory = tempfile.TemporaryDirectory(prefix="zelda-shader-ssh-")
        self.ssh_options = ["-oBatchMode=yes", "-oConnectTimeout=10", "-oControlMaster=auto",
                            "-oControlPath=" + self.ssh_directory.name + "/lease", "-oControlPersist=no"]

    def __enter__(self):
        try:
            self.directory.mkdir(parents=True, exist_ok=False)
            self._status("connecting")
            self.thread = threading.Thread(target=self._worker, name="shader-server-transport")
            self.thread.start()
            return self
        except BaseException:
            self.close()
            raise

    def __exit__(self, *_):
        self.close()

    def _status(self, phase, **facts):
        with self.status_lock:
            meaning = facts.pop("meaning", phase_meaning(phase))
            if phase in ("producer-check", "building"):
                facts["server_phase"] = "checking producer" if phase == "producer-check" else "building producer"
                if self.progress.get("total_jobs"):
                    phase, meaning = "preparing", "Preparing shaders"
            self.progress.update(phase=phase, meaning=meaning, **facts)
            publish_header(self.directory / "progress.tsv", self.progress, self.progress.keys())
            self.progress_at = time.monotonic()

    def poll(self):
        if self.error is not None:
            raise RuntimeError(f"server shader preparation failed: {self.error}") from self.error

    def _check(self, setup=None):
        if self.stop.is_set() or (self.directory / "cancelled").exists():
            raise Cancelled()
        if self.lease is not None and self.lease.poll() is not None and not self.remote_cancelled:
            raise RuntimeError(f"remote transport lease exited {self.lease.returncode}; see lease.err")
        if setup is not None and setup.is_set():
            raise SetupObsolete()

    def _spawn(self, command, *, setup=None, **kwargs):
        with self.lock:
            self._check(setup)
            process = subprocess.Popen(command, start_new_session=True, **kwargs)
            self.processes.add(process)
        return process

    def run(self, command, *, stdout=None, setup=None):
        with (self.directory / "transport.log").open("ab", buffering=0) as log:
            log.write((shlex.join(command) + "\n").encode())
            process = self._spawn(command, setup=setup, stdin=subprocess.DEVNULL,
                                  stdout=stdout if stdout is not None else log, stderr=log)
            try:
                while process.poll() is None:
                    self._check(setup)
                    (self.stop if setup is None else setup).wait(0.1)
                if process.returncode:
                    raise RuntimeError(f"command exited {process.returncode}: {shlex.join(command)}")
            finally:
                self._reap(process)

    def _reap(self, process):
        if process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
        process.wait()
        with self.lock:
            self.processes.discard(process)

    def ssh(self, script, *, setup=None):
        self.run(["ssh", *self.ssh_options, self.server,
                  capped_command("sh -c " + shlex.quote(script), self.cpu_limit, self.remote_slice)], setup=setup)

    def _owned_command(self, command, *, cold_token=None):
        # setsid can fork when SSH's command is already a process-group leader.
        # Wait for that child or SSH closes stdin before its first chunk claim.
        args = ["setsid", "--wait", "python3", self.remote + "/helper.py",
                "run-cold" if cold_token else "run", self.remote_root, self.remote]
        if cold_token:
            args.append(cold_token)
        script = remote_command([*args, command])
        return ["ssh", *self.ssh_options, self.server,
                capped_command(script, self.cpu_limit, self.remote_slice)]

    def _open_remote(self, request, setup):
        identity = request["compiler"]
        base = self.remote_root + "/" + identity
        self.remote = base + "/runs/" + self.token
        self.remote_cache = self.remote + "/selected"
        selected = self.producer_revision or "HEAD"
        revision = subprocess.check_output(["git", "-C", str(self.root), "rev-parse", "--verify",
                                            selected + "^{commit}"], text=True).strip()
        if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
            raise ValueError("invalid canonical source revision")
        source = base + "/source-" + revision
        atomic_text(self.directory / "source-revision", revision + "\n")
        self.ssh("mkdir -p " + remote_command([self.remote, source]), setup=setup)
        helper = Path(__file__).with_name("server_preparation_remote.py")
        mirror(self, [str(helper.with_name("cpu_envelope.py")), self.server + ":" + self.remote + "/cpu_envelope.py"],
               setup=setup)
        mirror(self, [str(helper), self.server + ":" + self.remote + "/helper.py"], setup=setup)
        mirror(self, [str(helper.with_name("server_preparation_packet.py")),
                         self.server + ":" + self.remote + "/packet.py"], setup=setup)
        self._acquire_lease(setup=setup)
        self.ssh(remote_command(["python3", self.remote + "/packet.py", self.remote, "--check"]), setup=setup)
        return identity, revision, source, base

    def _acquire_lease(self, *, setup=None):
        script = remote_command(["python3", self.remote + "/helper.py", "control", self.remote_root,
                                 self.remote, self.remote_cache + "/native-source", str(self.cpu_limit), self.remote_slice])
        cleanup = ("rc=$?; trap - EXIT; systemctl --user stop " + shlex.quote(self.remote_slice) +
                   " || rc=1; systemctl --user revert " + shlex.quote(self.remote_slice) + " || rc=1; exit $rc")
        # The SSH-side shell remains outside its owned slice solely to stop it
        # and remove its runtime override after the lease process has exited.
        wrapper = ("trap " + shlex.quote(cleanup) + " EXIT; trap 'exit 129' HUP; trap 'exit 143' TERM; (" +
                   capped_command(script, self.cpu_limit, self.remote_slice) + ")")
        command = ["ssh", *self.ssh_options, self.server, wrapper]
        with (self.directory / "lease.err").open("ab", buffering=0) as errors:
            self.lease = self._spawn(command, setup=setup, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
        header = self._lease_header(setup=setup)
        if header.get("kind") != "lease" or header.get("version") != 1 or header.get("cpu_limit") != self.cpu_limit:
            raise ValueError("invalid remote lease handshake")
        if (type(header.get("cpus")) is not int or header["cpus"] < 1 or
                header.get("quota_percent") != self.cpu_limit * header["cpus"] or header.get("slice") != self.remote_slice or
                header.get("common_parent") != cpu_envelope.COMMON):
            raise ValueError("server quota does not match available machine CPU count")
        publish_header(self.directory / "quota.tsv", header, ("cpu_limit", "cpus", "quota_percent", "slice", "common_parent"))
        self.remote_cpus = header["cpus"]

    def _lease_read(self, *, setup=None):
        with selectors.DefaultSelector() as selector:
            selector.register(self.lease.stdout, selectors.EVENT_READ)
            while True:
                self._check(setup)
                if selector.select(timeout=0.1):
                    chunk = os.read(self.lease.stdout.fileno(), 65536)
                    if not chunk:
                        raise RuntimeError("remote file transport disconnected; see lease.err")
                    self.lease_buffer.extend(chunk)
                    return

    def _lease_header(self, *, setup=None):
        while (end := self.lease_buffer.find(b"\n")) < 0:
            if len(self.lease_buffer) > 4096:
                raise ValueError("oversize remote transport header")
            self._lease_read(setup=setup)
        header = bytes(self.lease_buffer[:end])
        del self.lease_buffer[:end + 1]
        return json.loads(header)

    def fetch_file(self, relative, target, *, max_bytes=256 * 1024 * 1024):
        self._check()
        request = json.dumps({"kind": "fetch", "path": str(relative)}) + "\n"
        self.lease.stdin.write(request.encode())
        self.lease.stdin.flush()
        size = self._lease_header().get("size")
        if type(size) is not int or not 0 <= size <= max_bytes:
            raise ValueError("invalid remote file extent")
        digest = hashlib.sha256()

        def stream_into(output):
            remaining = size
            while remaining:
                self._check()
                if not self.lease_buffer:
                    self._lease_read()
                count = min(remaining, len(self.lease_buffer))
                chunk = memoryview(self.lease_buffer)[:count]
                digest.update(chunk)
                output.write(chunk)
                chunk.release()
                del self.lease_buffer[:count]
                remaining -= count

        if hasattr(target, "write"):
            stream_into(target)
        else:
            with target.open("xb") as output:
                stream_into(output)
        return digest.hexdigest()

    def _owned(self, command, *, setup=None):
        self.run(self._owned_command(command), setup=setup)

    def _worker(self):
        try:
            while not (self.directory / "request.tsv").exists():
                self._check()
                self.stop.wait(0.1)
            request, self.source_root = parse_request(self.directory / "request.tsv", self.expected)
            self.expected = request["compiler"]
            if request["scope"] != "known":
                raise ValueError("offline producer requires the frozen selected scope")
            from server_preparation_selected import Selected
            self.pipeline = Selected(self, request)
            try:
                self.pipeline.run()
            finally:
                self.pipeline.close()
            self.completed = True
        except Cancelled:
            self.stop.set()
            self._status("cancelling")
            self._cancel_remote()
            self._status("cancelled", lease_released=self.lease_released and self.cleanup_error is None)
        except Exception as error:
            if self.error is None and (self.stop.is_set() or (self.directory / "cancelled").exists()):
                self._cancel_remote()
                return
            self.error = error
            self._status("failed")
            atomic_text(self.directory / "failed.txt", str(error) + "\n")
            self._cancel_remote()

    def _cancel_remote(self):
        with self.cancel_lock:
            if self.lease is None:
                self.lease_released = True
                return
            if self.remote_cancelled:
                return
            self.remote_cancelled = True
            try:
                self.lease.stdin.close()
                # A fetch can be in flight when the consumer closes. Drain it
                # without publication so the remote finally block can run, not
                # block forever writing to an abandoned stdout pipe.
                deadline = time.monotonic() + 8
                with selectors.DefaultSelector() as selector:
                    selector.register(self.lease.stdout, selectors.EVENT_READ)
                    while self.lease.poll() is None and time.monotonic() < deadline:
                        if selector.select(timeout=0.1):
                            os.read(self.lease.stdout.fileno(), 65536)
                code = self.lease.wait(timeout=max(0.01, deadline - time.monotonic()))
                if code:
                    self.cleanup_error = RuntimeError(f"remote lease cleanup exited {code}; see lease.err")
                else:
                    self.lease_released = True
            except (OSError, subprocess.TimeoutExpired) as error:
                self.cleanup_error = RuntimeError(f"remote cancellation failed: {error}")
            finally:
                self._reap(self.lease)
                self.lease.stdout.close()
                self.error = self.error or self.cleanup_error

    def close(self):
        if self.closed:
            return
        self.closed = True
        self.stop.set()
        if self.directory.exists() and not self.completed and self.error is None:
            atomic_text(self.directory / "cancelled", "cancelled\n")
        with self.lock:
            processes = list(self.processes)
        for process in processes:
            if process is self.lease:
                continue
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        self._cancel_remote()
        if self.thread is not None:
            self.thread.join(timeout=12)
            if self.thread.is_alive():
                self.cleanup_error = RuntimeError("shader transport did not join after cancellation")
                self.error = self.error or self.cleanup_error
        if self.thread is None or not self.thread.is_alive():
            self.ssh_directory.cleanup()
        if self.error is not None and self.directory.exists():
            try:
                atomic_text(self.directory / "failed.txt", str(self.error) + "\n")
            except OSError:
                pass
