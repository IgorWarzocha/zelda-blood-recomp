"""Offline SSH-owned CPU preparation, joined and released before any game launch."""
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
    HEX, atomic_text, parse_request, publish_files, publish_header, remote_command,
)
from server_preparation_setup import capped_command, prepare
from server_preparation_broker import Broker, CHUNK_SIZE
from offline_preparation_progress import phase_meaning


class Cancelled(Exception):
    pass


class Session:
    def __init__(self, root, out, server, expected_compiler_id, *, game_root=None,
                 cpu_limit=75, cold_workers=10, producer_revision=None, resume=None):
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
        self.resume = resume
        if type(cpu_limit) not in (int, float) or not 1 <= cpu_limit <= 75 or cpu_limit != int(cpu_limit):
            raise ValueError("CPU limit must be an integer percentage from 1 to 75")
        cpu_limit = int(cpu_limit)
        self.cpu_limit = cpu_limit
        if type(cold_workers) is not int or not 1 <= cold_workers <= 32:
            raise ValueError("cold workers must be an integer from 1 to 32")
        self.cold_workers = cold_workers
        self.token = uuid.uuid4().hex
        self.remote_slice = "zelda_shader_" + self.token + ".slice"
        self.progress = dict(version=1, server=server, cpu_limit=cpu_limit, policy="chunks", chunk_size=CHUNK_SIZE)
        self.progress_at = 0
        self.broker = None
        self.game_root = Path(game_root or self.root.parent / "zelda_pc/build").resolve()
        self.remote_romfs = "/home/igorw/Work/zelda-rust/build/native-preparation-assets/oot-update/romfs"
        self.stop = threading.Event()
        self.lock = threading.Lock()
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
        meaning = facts.pop("meaning", phase_meaning(phase))
        self.progress.update(phase=phase, meaning=meaning, **facts)
        publish_header(self.directory / "progress.tsv", self.progress, self.progress.keys())
        self.progress_at = time.monotonic()

    def poll(self):
        if self.error is not None:
            raise RuntimeError(f"server shader preparation failed: {self.error}") from self.error

    def _check(self):
        if self.stop.is_set() or (self.directory / "cancelled").exists():
            raise Cancelled()
        if self.lease is not None and self.lease.poll() is not None:
            raise RuntimeError(f"remote transport lease exited {self.lease.returncode}; see lease.err")

    def _spawn(self, command, **kwargs):
        with self.lock:
            self._check()
            process = subprocess.Popen(command, start_new_session=True, **kwargs)
            self.processes.add(process)
        return process

    def run(self, command, *, stdout=None):
        with (self.directory / "transport.log").open("ab", buffering=0) as log:
            log.write((shlex.join(command) + "\n").encode())
            process = self._spawn(command, stdin=subprocess.DEVNULL,
                                  stdout=stdout if stdout is not None else log, stderr=log)
            try:
                while process.poll() is None:
                    self._check()
                    self.stop.wait(0.1)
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

    def ssh(self, script):
        self.run(["ssh", *self.ssh_options, self.server,
                  capped_command("sh -c " + shlex.quote(script), self.cpu_limit, self.remote_slice)])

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

    def _acquire_lease(self):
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
            self.lease = self._spawn(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
        header = self._lease_header()
        if header.get("kind") != "lease" or header.get("version") != 1 or header.get("cpu_limit") != self.cpu_limit:
            raise ValueError("invalid remote lease handshake")
        if (type(header.get("cpus")) is not int or header["cpus"] < 1 or
                header.get("quota_percent") != self.cpu_limit * header["cpus"] or header.get("slice") != self.remote_slice):
            raise ValueError("server quota does not match available machine CPU count")
        publish_header(self.directory / "quota.tsv", header, ("cpu_limit", "cpus", "quota_percent", "slice"))
        self.remote_cpus = header["cpus"]

    def _lease_read(self):
        with selectors.DefaultSelector() as selector:
            selector.register(self.lease.stdout, selectors.EVENT_READ)
            while True:
                self._check()
                if selector.select(timeout=0.1):
                    chunk = os.read(self.lease.stdout.fileno(), 65536)
                    if not chunk:
                        raise RuntimeError("remote file transport disconnected; see lease.err")
                    self.lease_buffer.extend(chunk)
                    return

    def _lease_header(self):
        while (end := self.lease_buffer.find(b"\n")) < 0:
            if len(self.lease_buffer) > 4096:
                raise ValueError("oversize remote transport header")
            self._lease_read()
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
        with target.open("xb") as output:
            while size:
                self._check()
                if not self.lease_buffer:
                    self._lease_read()
                count = min(size, len(self.lease_buffer))
                output.write(self.lease_buffer[:count])
                del self.lease_buffer[:count]
                size -= count

    def _owned(self, command):
        self.run(self._owned_command(command))

    def _worker(self):
        try:
            while not (self.directory / "request.tsv").exists():
                self._check()
                self.stop.wait(0.1)
            request, self.source_root = parse_request(self.directory / "request.tsv", self.expected)
            if request["scope"] == "warm":
                self._status("complete", meaning="captured warm inventory needs no offline work")
            else:
                prepare(self, request)
                self._stream(request)
            self.completed = True
        except Cancelled:
            self.stop.set()
            self._status("cancelling")
            self._cancel_remote()
            self._status("cancelled", lease_released=self.lease_released and self.cleanup_error is None)
        except Exception as error:
            if self.stop.is_set() or (self.directory / "cancelled").exists():
                self._cancel_remote()
                return
            self.error = error
            self._status("failed")
            atomic_text(self.directory / "failed.txt", str(error) + "\n")
            self._cancel_remote()

    def _header(self, event, request, inventory=None):
        keys = ("version", "compiler", "work", "sources", "recipes", "graphics", "optimize", "policy", "chunk_size")
        if event.get("version") != 3 or event.get("compiler") != request["compiler"]:
            raise ValueError("producer version/compiler mismatch")
        if type(event.get("optimize")) is not int or event["optimize"] != int(request["optimize"]):
            raise ValueError("producer optimization mode differs from execution request")
        if event.get("policy") != "chunks" or type(event.get("chunk_size")) is not int or event["chunk_size"] != CHUNK_SIZE:
            raise ValueError("producer chunk policy differs from execution request")
        if not isinstance(event.get("work"), str) or not HEX.fullmatch(event["work"]):
            raise ValueError("invalid producer work identity")
        for key in ("sources", "recipes", "graphics"):
            if type(event.get(key)) is not int or event[key] < 0:
                raise ValueError("invalid producer inventory count")
        if inventory and any(event[key] != inventory[key] for key in keys):
            raise ValueError("producer terminal inventory changed")
        if self.resume is not None:
            self.resume.check_inventory(event)
        return keys

    def _lines(self, stream):
        pending = bytearray()
        with selectors.DefaultSelector() as selector:
            selector.register(stream, selectors.EVENT_READ)
            while True:
                self._check()
                if not selector.select(timeout=0.1):
                    continue
                chunk = os.read(stream.fileno(), 65536)
                if not chunk:
                    if pending:
                        raise ValueError("truncated producer event")
                    return
                pending.extend(chunk)
                while (end := pending.find(b"\n")) >= 0:
                    if end > 128 * 1024 * 1024:
                        raise ValueError("oversize producer event")
                    line = bytes(pending[:end + 1])
                    del pending[:end + 1]
                    yield line
                if len(pending) > 128 * 1024 * 1024:
                    raise ValueError("oversize producer event")

    def _stream(self, request):
        revision = (self.directory / "source-revision").read_text().strip()
        if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
            raise ValueError("offline producer lacks a complete committed source revision")
        command = remote_command(["env", "-u", "ZELDA_NATIVE_PREP_STREAM", "-u", "ZELDA_NATIVE_PREP_SERVER_SHARE",
                                  "ZELDA_OFFLINE_PRODUCER_REVISION=" + revision,
                                  "ZELDA_NATIVE_SPIRV_OPTIMIZE=" + request["optimize"],
                                  self.remote + "/prepare-shaders", "--stream", self.remote + "/request.tsv",
                                  self.remote_romfs,
                                  self.remote_cache])
        inventory = None
        done = None
        sequence = 0
        indices = set()
        with (self.directory / "producer.err").open("ab", buffering=0) as errors, \
             (self.directory / "producer.jsonl").open("ab", buffering=0) as raw, \
             (self.directory / "ready.tsv").open("xb", buffering=0) as ready:
            process = self._spawn(self._owned_command(command), stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=errors)
            try:
                for line in self._lines(process.stdout):
                    self._check()
                    raw.write(line)
                    event = json.loads(line)
                    if done is not None:
                        raise ValueError("producer event after completion")
                    kind = event.get("kind")
                    if kind == "inventory-files" and inventory is None:
                        files = event["files"]
                        if not isinstance(files, list) or not 1 <= len(files) <= 256:
                            raise ValueError("invalid producer inventory chunk")
                        publish_files(self, files)
                    elif kind == "inventory" and inventory is None:
                        keys = self._header(event, request)
                        publish_files(self, event["files"])
                        self.broker = Broker(self.directory, event)
                        publish_header(self.directory / "inventory-ready", event, keys)
                        inventory = event
                        self._status("preparing", completed_jobs=0, claimed_jobs=0,
                                     total_jobs=self.broker.total, sources_total=event["sources"],
                                     recipes_total=event["recipes"], graphics_total=event["graphics"],
                                     compute_completed=0, graphics_completed=0,
                                     typed_completed=0, unavailable_completed=0)
                    elif kind == "claim-next" and inventory is not None:
                        response = self.broker.server_next(event)
                        try:
                            process.stdin.write(response.encode())
                            process.stdin.flush()
                        except BrokenPipeError as error:
                            code = process.poll()
                            raise RuntimeError(
                                f"remote producer closed claim input before response sequence={event['sequence']} "
                                f"chunk={self.broker.active['server']} exit={code if code is not None else 'pending'}; "
                                "see producer.err for the remote failure") from error
                        self._status("preparing", claimed_jobs=self.broker.claimed_jobs("server"))
                    elif kind == "coverage" and inventory is not None:
                        for key in ("declared_programs", "declared_stages", "unresolved_declarations"):
                            if type(event.get(key)) is not int or event[key] < 0:
                                raise ValueError("invalid offline coverage progress count")
                        publish_files(self, event["files"])
                        atomic_text(self.directory / "coverage-files.json", json.dumps(event["files"]) + "\n")
                        self._status("offline-coverage", declared_programs=event["declared_programs"],
                                     declared_stages=event["declared_stages"],
                                     unresolved_declarations=event["unresolved_declarations"],
                                     whole_title_ready=False)
                    elif kind == "job" and inventory is not None:
                        index = event["index"]
                        source = event["source"]
                        outcome = event["outcome"]
                        fingerprint = event.get("fingerprint") or "-"
                        if type(index) is not int or index < 0 or index >= self.broker.total or index in indices:
                            raise ValueError("invalid or duplicate producer job index")
                        self.broker.check_server_job(index)
                        if not isinstance(source, str) or not HEX.fullmatch(source):
                            raise ValueError("invalid producer source identity")
                        if outcome not in ("compute", "graphics", "typed", "unavailable"):
                            raise ValueError("invalid producer outcome")
                        if fingerprint != "-" and not HEX.fullmatch(fingerprint):
                            raise ValueError("invalid producer fingerprint")
                        publish_files(self, event["files"])
                        detail = event.get("detail") or ""
                        if self.resume is not None:
                            self.resume.checked(event)
                        encoded = detail.encode("utf-8").hex() or "-"
                        ready.write(f"{sequence}\t{index}\t{source}\t{outcome}\t{fingerprint}\t{encoded}\n".encode())
                        os.fsync(ready.fileno())
                        indices.add(index)
                        self.broker.published_server_job(index)
                        self.progress[outcome + "_completed"] += 1
                        sequence += 1
                        if time.monotonic() - self.progress_at >= 1:
                            self._status("preparing", completed_jobs=sequence)
                    elif kind == "done" and inventory is not None:
                        keys = self._header(event, request, inventory)
                        for key in ("artifacts", "graphics_artifacts", "generic_graphics_artifacts", "typed", "unavailable", "events",
                                    "declared_programs", "declared_stages", "unresolved_declarations"):
                            if type(event.get(key)) is not int or event[key] < 0:
                                raise ValueError("invalid producer terminal count")
                        if event["events"] != sequence:
                            raise ValueError("producer completed with missing job outcomes")
                        self.broker.finish_server(sequence)
                        if event["artifacts"] + event["graphics_artifacts"] + event["typed"] + event["unavailable"] != sequence:
                            raise ValueError("producer terminal outcome counts differ")
                        if type(event.get("whole_title_ready")) is not bool:
                            raise ValueError("producer omitted whole-title coverage status")
                        publish_files(self, event["coverage_files"])
                        atomic_text(self.directory / "coverage-files.json", json.dumps(event["coverage_files"]) + "\n")
                        done = (event, (*keys, "artifacts", "graphics_artifacts", "generic_graphics_artifacts",
                                        "typed", "unavailable", "events", "declared_programs", "declared_stages",
                                        "unresolved_declarations", "whole_title_ready"))
                    else:
                        raise ValueError(f"unexpected producer event: {kind}")
                while process.poll() is None:
                    self._check()
                    self.stop.wait(0.05)
                code = process.returncode
                if code or done is None:
                    raise RuntimeError(f"remote producer exited {code}; jobs={sequence}; completion={done is not None}; see producer.err")
                publish_header(self.directory / "done.tsv", *done)
                self._status("offline-finished", completed_jobs=sequence, total_jobs=sequence,
                             graphics_artifacts=done[0]["graphics_artifacts"],
                             generic_graphics_artifacts=done[0]["generic_graphics_artifacts"],
                             declared_programs=done[0]["declared_programs"], declared_stages=done[0]["declared_stages"],
                             unresolved_declarations=done[0]["unresolved_declarations"],
                             whole_title_ready=done[0]["whole_title_ready"])
            finally:
                process.stdout.close()
                try:
                    process.stdin.close()
                except BrokenPipeError:
                    pass
                self._reap(process)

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
