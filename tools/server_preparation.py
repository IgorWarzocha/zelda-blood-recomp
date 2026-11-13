"""One run's SSH-owned native CPU preparation and incremental artifact transport."""
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import signal
import subprocess
import threading
import uuid

from server_preparation_transport import (
    HEX, atomic_text, parse_request, publish_files, publish_header, remote_command,
)


class Cancelled(Exception):
    pass


class Session:
    def __init__(self, root, out, server, expected_compiler_id, *, game_root=None):
        self.root = Path(root).resolve()
        self.directory = Path(out).resolve() / "shader-server"
        self.server = server
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.@-]*", server):
            raise ValueError("shader server must be an SSH host alias")
        if expected_compiler_id is not None and not HEX.fullmatch(expected_compiler_id):
            raise ValueError("invalid expected compiler identity")
        self.expected = expected_compiler_id
        self.game_root = Path(game_root or self.root.parent / "zelda_pc/build").resolve()
        self.remote_romfs = "/home/igorw/Work/zelda-rust/build/native-preparation-assets/oot-update/romfs"
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.cancel_lock = threading.Lock()
        self.remote_cancelled = False
        self.processes = set()
        self.error = None
        self.thread = None
        self.remote = None
        self.remote_cache = None
        self.remote_lock = "/home/igorw/Work/zelda-rust/build/native-server-preparation/active"
        self.source_root = None
        self.remote_locked = False
        self.completed = False
        self.closed = False

    def __enter__(self):
        try:
            self.directory.mkdir(parents=True, exist_ok=False)
            self.thread = threading.Thread(target=self._worker, name="shader-server-transport")
            self.thread.start()
            return self
        except BaseException:
            self.close()
            raise

    def __exit__(self, *_):
        self.close()

    def environment(self, env):
        result = dict(env)
        result["ZELDA_NATIVE_PREP_STREAM"] = str(self.directory)
        return result

    def poll(self):
        if self.error is not None:
            raise RuntimeError(f"server shader preparation failed: {self.error}") from self.error

    def _check(self):
        if self.stop.is_set() or (self.directory / "cancelled").exists():
            raise Cancelled()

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
        self.run(["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", self.server, script])

    def _setup(self, request):
        identity = request["compiler"]
        base = "/home/igorw/Work/zelda-rust/build/native-server-preparation/" + identity
        self.remote = base + "/runs/" + uuid.uuid4().hex
        self.remote_cache = "/home/igorw/Work/zelda-rust/build/native-preparation-assets/warm-cache"
        revision = subprocess.check_output(["git", "-C", str(self.root), "rev-parse", "HEAD"], text=True).strip()
        if not re.fullmatch(r"[0-9a-f]{40,64}", revision):
            raise ValueError("invalid canonical source revision")
        source = base + "/source-" + revision
        atomic_text(self.directory / "source-revision", revision + "\n")
        self.remote_locked = True
        self.ssh("mkdir -p " + shlex.quote(base) + " && mkdir " + shlex.quote(self.remote_lock) +
                 " && printf '%s\\n' " + shlex.quote(self.remote) + " > " + shlex.quote(self.remote_lock + "/owner"))
        self.ssh("mkdir -p " + remote_command([self.remote, source, self.remote_cache + "/native-source"]))
        archive = self.directory / "source.tar"
        with archive.open("xb") as output:
            self.run(["git", "-C", str(self.root), "archive", "--format=tar", revision], stdout=output)
        self.run(["rsync", "--protect-args", str(archive), self.server + ":" + self.remote + "/source.tar"])
        self.ssh("tar -xf " + shlex.quote(self.remote + "/source.tar") + " -C " + shlex.quote(source) +
                 " && rm " + shlex.quote(self.remote + "/source.tar"))
        archive.unlink()
        target = "/home/igorw/Work/zelda-rust/build/native-cpu-preparation-target"
        build = ("cd " + shlex.quote(source) + " && env -u C_INCLUDE_PATH -u CPLUS_INCLUDE_PATH "
                 "CARGO_PROFILE_RELEASE_DEBUG=2 CARGO_TARGET_DIR=" + shlex.quote(target) +
                 " cargo build --release --offline --locked -p host --bin prepare-shaders && "
                 "cp " + shlex.quote(target + "/release/prepare-shaders") + " " +
                 shlex.quote(self.remote + "/prepare-shaders"))
        # The wrapper owns a process group even during setup; cancellation can
        # kill Cargo, its compiler children, and the producer without broad kills.
        self._owned(build)
        identity_path = self.directory / "remote-compiler-id"
        with identity_path.open("xb") as output:
            self.run(["ssh", "-oBatchMode=yes", self.server,
                      remote_command([self.remote + "/prepare-shaders", "--compiler-id"])], stdout=output)
        if identity_path.read_text().strip() != identity:
            raise ValueError("frozen server compiler identity differs from execution device request")
        # Mirror only inputs. Completed products remain in their normal immutable
        # namespace across cancellation and bounded producer retry/resumption.
        excludes = ["--exclude=/native-artifacts/", "--exclude=/native-eligibility/",
                    "--exclude=/" + "?" * 64 + "/"]
        self.run(["rsync", "-rt", "--checksum", "--protect-args", "--no-links", "--delete", *excludes,
                  str(self.source_root) + "/", self.server + ":" + self.remote_cache + "/native-source/"])
        romfs = self.game_root / "oot-update/romfs"
        if not (romfs / "index.json").is_file() or not (romfs / "romfs.bin").is_file():
            raise ValueError("selected game root lacks actual RomFS index/blob")
        # --checksum verifies the selected host assets against the private server
        # copy, including when a custom --game-root reuses equal-size filenames.
        self.run(["rsync", "-rL", "--checksum", "--protect-args", "--delete",
                  str(romfs) + "/", self.server + ":" + self.remote_romfs + "/"])
        self.run(["rsync", "--protect-args", str(self.directory / "request.tsv"),
                  self.server + ":" + self.remote + "/request.tsv"])

    def _owned_command(self, command):
        pid = shlex.quote(self.remote + "/pid")
        wrapper = ("echo $$ > " + pid + "; trap " + shlex.quote("rm -f " + pid) +
                   " EXIT; sh -c " + shlex.quote(command))
        return ["ssh", "-oBatchMode=yes", "-oConnectTimeout=10", self.server,
                "exec setsid sh -c " + shlex.quote(wrapper)]

    def _owned(self, command):
        self.run(self._owned_command(command))

    def _worker(self):
        try:
            while not (self.directory / "request.tsv").exists():
                self._check()
                self.stop.wait(0.1)
            request, self.source_root = parse_request(self.directory / "request.tsv", self.expected)
            self._setup(request)
            self._stream(request)
        except Cancelled:
            self.stop.set()
            self._cancel_remote()
        except Exception as error:
            self.error = error
            atomic_text(self.directory / "failed.txt", str(error) + "\n")
            self._cancel_remote()

    def _credit(self, sequence):
        while True:
            self._check()
            ack = self.directory / "ack"
            count = 0
            if ack.exists():
                fields = ack.read_text().split()
                if len(fields) != 1 or not fields[0].isdigit():
                    raise ValueError("malformed consumer acknowledgment")
                count = int(fields[0])
                if count < 0 or count > sequence:
                    raise ValueError("consumer acknowledgment exceeds published jobs")
            if sequence - count < 32:
                return
            self.stop.wait(0.05)

    def _header(self, event, request, inventory=None):
        keys = ("version", "compiler", "work", "sources", "recipes")
        if event.get("version") != 1 or event.get("compiler") != request["compiler"]:
            raise ValueError("producer version/compiler mismatch")
        if not isinstance(event.get("work"), str) or not HEX.fullmatch(event["work"]):
            raise ValueError("invalid producer work identity")
        for key in ("sources", "recipes"):
            if type(event.get(key)) is not int or event[key] < 0:
                raise ValueError("invalid producer inventory count")
        if inventory and any(event[key] != inventory[key] for key in keys):
            raise ValueError("producer terminal inventory changed")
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
        command = remote_command([self.remote + "/prepare-shaders", "--stream", self.remote + "/request.tsv",
                                  self.remote_romfs,
                                  self.remote_cache])
        inventory = None
        done = None
        sequence = 0
        indices = set()
        with (self.directory / "producer.err").open("ab", buffering=0) as errors, \
             (self.directory / "producer.jsonl").open("ab", buffering=0) as raw, \
             (self.directory / "ready.tsv").open("xb", buffering=0) as ready:
            process = self._spawn(self._owned_command(command), stdin=subprocess.DEVNULL,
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
                        publish_header(self.directory / "inventory-ready", event, keys)
                        inventory = event
                    elif kind == "job" and inventory is not None:
                        self._credit(sequence)
                        index = event["index"]
                        source = event["source"]
                        outcome = event["outcome"]
                        fingerprint = event.get("fingerprint") or "-"
                        if type(index) is not int or index < 0 or index >= inventory["sources"] + inventory["recipes"] or index in indices:
                            raise ValueError("invalid or duplicate producer job index")
                        if not isinstance(source, str) or not HEX.fullmatch(source):
                            raise ValueError("invalid producer source identity")
                        if outcome not in ("compute", "typed", "unavailable"):
                            raise ValueError("invalid producer outcome")
                        if fingerprint != "-" and not HEX.fullmatch(fingerprint):
                            raise ValueError("invalid producer fingerprint")
                        publish_files(self, event["files"])
                        detail = event.get("detail") or ""
                        encoded = detail.encode("utf-8").hex() or "-"
                        ready.write(f"{sequence}\t{index}\t{source}\t{outcome}\t{fingerprint}\t{encoded}\n".encode())
                        os.fsync(ready.fileno())
                        indices.add(index)
                        sequence += 1
                    elif kind == "done" and inventory is not None:
                        keys = self._header(event, request, inventory)
                        for key in ("artifacts", "typed", "unavailable", "events"):
                            if type(event.get(key)) is not int or event[key] < 0:
                                raise ValueError("invalid producer terminal count")
                        if event["events"] != sequence or sequence != inventory["sources"] + inventory["recipes"]:
                            raise ValueError("producer completed with missing job outcomes")
                        if event["artifacts"] + event["typed"] + event["unavailable"] != sequence:
                            raise ValueError("producer terminal outcome counts differ")
                        done = (event, (*keys, "artifacts", "typed", "unavailable", "events"))
                    else:
                        raise ValueError(f"unexpected producer event: {kind}")
                code = process.wait()
                if code or done is None:
                    raise RuntimeError(f"remote producer exited {code}; jobs={sequence}; completion={done is not None}; see producer.err")
                publish_header(self.directory / "done.tsv", *done)
                self.completed = True
            finally:
                process.stdout.close()
                self._reap(process)

    def _cancel_remote(self):
        with self.cancel_lock:
            if not self.remote_locked or self.remote_cancelled:
                return
            self.remote_cancelled = True
            # Only this session's recorded group is targeted; never kill by name.
            script = ("if test -f " + shlex.quote(self.remote + "/pid") + "; then p=$(cat " +
                      shlex.quote(self.remote + "/pid") + "); kill -TERM -- -\"$p\" 2>/dev/null || :; "
                      "sleep 1; kill -KILL -- -\"$p\" 2>/dev/null || :; fi")
            try:
                subprocess.run(["ssh", "-oBatchMode=yes", "-oConnectTimeout=5", self.server, script],
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, timeout=8, check=False)
            except (OSError, subprocess.TimeoutExpired) as error:
                self.error = self.error or RuntimeError(f"remote cancellation failed: {error}")

    def close(self):
        if self.closed:
            return
        self.closed = True
        self.stop.set()
        if self.directory.exists() and not self.completed:
            atomic_text(self.directory / "cancelled", "cancelled\n")
        with self.lock:
            processes = list(self.processes)
        for process in processes:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        self._cancel_remote()
        if self.thread is not None:
            self.thread.join(timeout=12)
            if self.thread.is_alive():
                self.error = self.error or RuntimeError("shader transport did not join after cancellation")
        if self.remote_locked and (self.thread is None or not self.thread.is_alive()):
            try:
                subprocess.run(["ssh", "-oBatchMode=yes", "-oConnectTimeout=5", self.server,
                                "if test \"$(cat " + shlex.quote(self.remote_lock + "/owner") +
                                " 2>/dev/null)\" = " + shlex.quote(self.remote) + "; then rm " +
                                shlex.quote(self.remote_lock + "/owner") + " && rmdir " + shlex.quote(self.remote_lock) + "; fi"],
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, timeout=8, check=False)
            except (OSError, subprocess.TimeoutExpired) as error:
                self.error = self.error or error
        if self.error is not None and self.directory.exists():
            try:
                atomic_text(self.directory / "failed.txt", str(self.error) + "\n")
            except OSError:
                pass
