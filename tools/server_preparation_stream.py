"""Two offline CPU producers, one existing fixed-chunk ownership broker."""
import json
import os
import queue
import re
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from server_preparation_broker import Broker
from server_preparation_coverage import progress as coverage_progress, completed as coverage_completed
from server_preparation_desktop import Desktop
from server_preparation_events import header, terminal_counts
from server_preparation_node import Node
from server_preparation_transport import HEX, atomic_text, publish_files, publish_header, remote_command
from server_verified_files import VerifiedFiles


class Pipeline:
    def __init__(self, session, request):
        self.session = session
        self.request = request
        self.inbox = queue.Queue(maxsize=64)
        self.desktop = Desktop(session)
        self.nodes = {}
        self.expected = {"desktop"} if session.desktop_only else {"desktop", "server"}
        self.started = []
        self.startup_threads = []
        self.startup_lock = threading.Lock()
        self.discovery_ready = threading.Event()
        self.server_unused = threading.Event()
        self.native_selection = None
        self.input_records = {}
        self.server_input_seen = set()
        self.metadata_pool = ThreadPoolExecutor(max_workers=len(self.expected))
        self.metadata = {}
        self.inventory = None
        self.indices = set()
        self.sequence = 0
        self.progress_at = 0
        self.verified = None

    def start_desktop(self):
        self.session._status("desktop-producer-check")
        self.desktop.verify()
        session = self.session
        command = self.desktop.command(["env", "-u", "ZELDA_NATIVE_PREP_STREAM", "-u", "ZELDA_NATIVE_PREP_SERVER_SHARE",
            "ZELDA_NATIVE_SPIRV_OPTIMIZE=" + self.request["optimize"],
            session.cpu_executable, "--stream", session.directory / "request.tsv",
            session.game_root / "oot-update/romfs", session.source_root.parent], work=True)
        session._status("desktop-discovery")
        Node(session, "desktop", command, self.inbox, self.register)

    def wait_desktop_discovery(self):
        # Only the owner-validated final inventory header freezes this selection,
        # not the reader's first partial inventory-files batch.
        while not self.discovery_ready.wait(0.1):
            self.session._check()
        return self.native_selection

    def start_server(self):
        session = self.session
        revision = (session.directory / "source-revision").read_text().strip()
        if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", revision):
            raise ValueError("offline producer lacks a complete committed source revision")
        prepared = []
        if self.request["scope"] == "archive":
            plan, digest = session.discovery_plan
            prepared = ["ZELDA_OFFLINE_DISCOVERY_PLAN=" + session.remote_cache + "/native-source/" + plan,
                        "ZELDA_OFFLINE_DISCOVERY_PLAN_SHA256=" + digest,
                        "ZELDA_OFFLINE_INPUT_SELECTION=" + session.remote + "/prepared-input-selection.tsv",
                        "ZELDA_OFFLINE_INPUT_SELECTION_SHA256=" + session.input_selection_sha]
        command = remote_command(["env", "-u", "ZELDA_NATIVE_PREP_STREAM", "-u", "ZELDA_NATIVE_PREP_SERVER_SHARE",
            "ZELDA_OFFLINE_PRODUCER_REVISION=" + revision, "ZELDA_NATIVE_SPIRV_OPTIMIZE=" + self.request["optimize"],
            *prepared,
            session.remote + "/prepare-shaders", "--stream", session.remote + "/request.tsv",
            session.remote_romfs, session.remote_cache])
        Node(session, "server", session._owned_command(command), self.inbox, self.register)

    def register(self, node):
        with self.startup_lock:
            self.started.append(node)
        while not self.session.stop.is_set():
            try:
                self.inbox.put((node, {"kind": "node-started"}), timeout=0.1)
                return
            except queue.Full:
                continue

    def start(self, name, body):
        def startup():
            try:
                body()
            except Exception as error:
                self.setup_error(error)
        thread = threading.Thread(target=startup, name=name + "-offline-startup")
        self.startup_threads.append(thread)
        thread.start()

    def setup_error(self, error):
        if self.server_unused.is_set():
            return
        while not self.session.stop.is_set():
            try:
                self.inbox.put((None, error), timeout=0.1)
                return
            except queue.Full:
                continue

    def setup_result(self, task):
        if task.cancelled():
            return
        error = task.exception()
        if error is not None:
            self.setup_error(error)

    def setup_server(self):
        from server_preparation_setup import prepare
        prepare(self.session, self.request)
        self.start_server()

    def claim(self, node, event, ready):
        broker = self.session.broker
        os.fsync(ready.fileno())
        if node.name == "server":
            response = broker.server_next(event)
        else:
            completed = event.get("completed_chunk")
            request = dict(version=1, compiler=broker.compiler, work=broker.work, total=broker.total,
                chunk_size=5000, sequence=event["sequence"], completed_chunk="-" if completed is None else completed)
            publish_header(self.session.directory / "localclaim-request.tsv", request, request.keys())
            if not broker.service_local():
                raise ValueError("desktop claim was not consumed by the shared broker")
            chunk = broker.active["desktop"]
            if chunk is None:
                response = f"{event['sequence']}\t{broker.work}\t-\t0\t0\n"
            else:
                _, start, end, _ = broker.claims[chunk]
                response = f"{event['sequence']}\t{broker.work}\t{chunk}\t{start}\t{end}\n"
        node.reply(response)
        if (node.name == "desktop" and broker.exhausted["desktop"]
                and len(self.indices) == broker.total):
            self.skip_unused_server()
        self.session._status("preparing", **self.facts())

    def skip_unused_server(self):
        if "server" not in self.expected or self.session.broker.claimed_jobs("server"):
            return
        server = self.nodes.get("server")
        if server is not None and server.inventory is not None:
            return  # Already admitted: its empty claim/done is cheap and checked.
        self.server_unused.set()
        self.expected.remove("server")
        if server is not None:
            server.stopping.set()
            del self.nodes["server"]
        self.session.node_reports["server"] = dict(status="not-needed", events=0, claimed_jobs=0,
            reason="desktop completed all owned work before server admission; setup cancelled, not verified")
        self.session._status("preparing", server_phase="not-needed")
        # Stop only this run's lease/groups. Do not spend the warm-cache tail
        # finishing a producer build or discovery that cannot receive any work.
        self.start("unused-server-release", self.session._cancel_remote)

    def facts(self):
        broker = self.session.broker
        facts = dict(completed_jobs=self.sequence, total_jobs=broker.total,
                     claimed_jobs=sum(broker.claimed_jobs(name) for name in self.nodes),
                     live_nodes=sum(node.process.poll() is None for node in self.nodes.values()))
        facts["pending_nodes"] = len(self.expected - self.nodes.keys())
        for name, node in self.nodes.items():
            facts[name + "_claimed_jobs"] = broker.claimed_jobs(name)
            facts[name + "_completed_jobs"] = node.events
            chunk = broker.active[name]
            facts[name + "_pending_jobs"] = 0 if chunk is None else broker.claims[chunk][2] - broker.claims[chunk][1] - broker.published.get(chunk, 0)
            facts[name + "_phase"] = ("finished" if node.closed else "preparing" if chunk is not None
                                      else "loading plan" if node.inventory is None else "waiting for work")
        if "server" not in self.nodes:
            facts["server_phase"] = "not-needed" if self.server_unused.is_set() else self.session.progress.get("server_phase", "starting")
        return facts

    def inventory_event(self, node, event):
        session = self.session
        keys = header(event, self.request, self.inventory, session.resume)
        if node.name == "desktop":
            self.desktop.verify_active()
        elif self.request["scope"] == "archive" and self.server_input_seen != self.input_records.keys():
            raise ValueError("server consumed input union differs from the checked desktop plan")
        node.inventory = event
        if self.inventory is None:
            self.inventory = event
            session.broker = Broker(session.directory, event)
            publish_header(session.directory / "inventory-ready", event, keys)
            session._status("preparing", compute_completed=0, graphics_completed=0, candidate_completed=0,
                typed_completed=0, unavailable_completed=0, **self.facts())
        publish_files(session, event["files"], node=node.name, verified=self.verified)
        if node.name == "desktop":
            # The Rust producer enumerates its actual consumed dependency union.
            # Do not replace that proof with a second whole-cache directory walk.
            if not session.desktop_only and self.request["scope"] == "archive":
                if not self.input_records:
                    raise ValueError("archive producer did not publish its consumed input union")
                self.native_selection = dict(self.input_records)
            self.discovery_ready.set()

    def job(self, node, event, ready):
        session = self.session
        index, outcome = event["index"], event["outcome"]
        if type(index) is not int or index in self.indices or not 0 <= index < session.broker.total:
            raise ValueError("duplicate or invalid offline job index")
        session.broker.check_job(node.name, index)
        if outcome not in ("compute", "graphics", "candidate", "typed", "unavailable"):
            raise ValueError("invalid offline job outcome")
        source, fingerprint = event["source"], event.get("fingerprint") or "-"
        if not isinstance(source, str) or not HEX.fullmatch(source) or (fingerprint != "-" and not HEX.fullmatch(fingerprint)):
            raise ValueError("invalid offline product/source identity")
        publish_files(session, event["files"], node=node.name, verified=self.verified)
        if session.resume is not None:
            session.resume.checked(event)
        detail = (event.get("detail") or "").encode().hex() or "-"
        ready.write(f"{self.sequence}\t{index}\t{source}\t{outcome}\t{fingerprint}\t{detail}\n".encode())
        self.indices.add(index)
        session.broker.published_job(node.name, index)
        self.sequence += 1
        node.events += 1
        session.progress[outcome + "_completed"] += 1
        if time.monotonic() - self.progress_at >= 1:
            os.fsync(ready.fileno())
            session._status("preparing", **self.facts())
            self.progress_at = time.monotonic()

    def done_event(self, node, event):
        header(event, self.request, self.inventory, self.session.resume)
        for key in (*terminal_counts(event), "artifacts", "graphics_artifacts", "generic_graphics_artifacts", "typed", "unavailable", "events",
                    "declared_programs", "declared_stages", "unresolved_declarations"):
            if type(event.get(key)) is not int or event[key] < 0:
                raise ValueError("invalid offline terminal count")
        if event["events"] != node.events or type(event.get("whole_title_ready")) is not bool:
            raise ValueError("offline producer completed with missing outcomes or coverage state")
        self.session.broker.finish_node(node.name, node.events)
        if event["artifacts"] + event["graphics_artifacts"] + event.get("candidate_artifacts", 0) + event["typed"] + event["unavailable"] != node.events:
            raise ValueError("offline producer terminal outcomes differ")
        node.done = event

    def run(self):
        session = self.session
        self.verified = VerifiedFiles(session.source_root)
        self.start("desktop", self.start_desktop)
        if not session.desktop_only:
            self.start("server", self.setup_server)
        try:
            self.consume()
        except BaseException as error:
            if not session.stop.is_set() and not (session.directory / "cancelled").exists():
                session.error = error
            session.stop.set()
            raise

    def consume(self):
        session = self.session
        with (session.directory / "ready.tsv").open("xb", buffering=0) as ready, \
             (session.directory / "producer.jsonl").open("ab", buffering=0) as raw:
            while self.nodes.keys() != self.expected or not all(node.closed for node in self.nodes.values()):
                session._check()
                try:
                    node, event = self.inbox.get(timeout=0.1)
                except queue.Empty:
                    continue
                if node is not None and node.name == "server" and self.server_unused.is_set():
                    continue
                if isinstance(event, Exception):
                    raise event
                if event == {"kind": "node-started"}:
                    if node.name not in self.expected or node.name in self.nodes:
                        raise ValueError("duplicate or unexpected offline node registration")
                    self.nodes[node.name] = node
                    continue
                if event is None:
                    code = node.process.wait()
                    if code or node.done is None:
                        raise RuntimeError(f"{node.name} producer exited {code} before checked completion; see {node.error_name}")
                    node.closed = True
                    session._status("preparing", **self.facts())
                    session.node_reports[node.name] = dict(events=node.events, exit_code=code,
                        claimed_jobs=session.broker.claimed_jobs(node.name),
                        compiler=node.inventory["compiler"], work=node.inventory["work"],
                        unresolved_declarations=node.done["unresolved_declarations"])
                    # Each node has a distinct final-metadata destination. Once
                    # server stdout exits, no ordinary server fetch remains;
                    # its final coverage can use that lease pipe while desktop
                    # results continue draining through the single broker owner.
                    self.metadata[node.name] = self.metadata_pool.submit(
                        coverage_completed, session, node.name, node.done, node.inventory)
                    self.metadata[node.name].add_done_callback(self.setup_result)
                    continue
                raw.write((json.dumps(dict(node=node.name, **event), separators=(",", ":")) + "\n").encode())
                kind = event.get("kind")
                if node.done is not None:
                    raise ValueError("offline event arrived after producer completion")
                if kind == "inventory-files" and node.inventory is None:
                    files = event["files"]
                    if not isinstance(files, list) or not 1 <= len(files) <= 256:
                        raise ValueError("invalid source inventory publication")
                    if node.name == "server" and self.request["scope"] == "archive":
                        for record in files:
                            expected = self.input_records.get(record["path"])
                            if expected is None or record["sha256"] != expected["sha256"]:
                                raise ValueError("server input byte proof differs from selected desktop input")
                            self.server_input_seen.add(record["path"])
                    else:
                        publish_files(session, files, node=node.name, verified=self.verified)
                    if node.name == "desktop":
                        for record in files:
                            name = record["path"]
                            if name in self.input_records and self.input_records[name] != record:
                                raise ValueError("conflicting producer input proof")
                            self.input_records[name] = record
                elif kind == "inventory" and node.inventory is None:
                    self.inventory_event(node, event)
                elif kind == "claim-next" and node.inventory is not None:
                    node.pending_claim = event
                elif kind == "job" and node.inventory is not None:
                    self.job(node, event, ready)
                elif kind == "coverage" and node.inventory is not None:
                    coverage_progress(session, node.name, event, node.inventory)
                elif kind == "done" and node.inventory is not None:
                    self.done_event(node, event)
                else:
                    raise ValueError(f"unexpected {node.name} offline producer event: {kind}")
                for peer in tuple(self.nodes.values()):
                    if peer.inventory is not None and peer.pending_claim is not None:
                        self.claim(peer, peer.pending_claim, ready)
                        peer.pending_claim = None
            os.fsync(ready.fileno())
        files = []
        for name, future in self.metadata.items():
            checked = future.result()
            session.node_reports[name]["coverage_files"] = checked
            files.extend(checked)
        atomic_text(session.directory / "coverage-files.json", json.dumps(files) + "\n")
        if len(self.indices) != session.broker.total:
            raise ValueError("combined offline producers did not cover every unique owned job")
        totals = {key: sum(node.done.get(key, 0) for node in self.nodes.values()) for key in
                  ("artifacts", "graphics_artifacts", "generic_graphics_artifacts", "candidate_artifacts", "candidate_cache_hits", "typed", "unavailable")}
        session.progress.pop("unresolved_declarations", None)
        session._status("offline-finished", whole_title_ready=False, **totals, **self.facts(),
            declared_programs=next(iter(self.nodes.values())).done["declared_programs"],
            declared_stages=next(iter(self.nodes.values())).done["declared_stages"],
            coverage_scope="checked-per-node-manifests-not-whole-title-readiness")
        publish_header(session.directory / "done.tsv", session.progress, session.progress.keys())

    def close(self):
        failure = None
        for thread in self.startup_threads:
            thread.join(timeout=12)
            if thread.is_alive():
                failure = RuntimeError("offline startup did not join after cancellation")
        self.metadata_pool.shutdown(wait=True, cancel_futures=True)
        try:
            self.desktop.close()
        except Exception as error:
            failure = error
        for node in self.started:
            try:
                node.close(self.session)
            except Exception as error:
                failure = failure or error
        if self.verified is not None:
            self.verified.close()
            self.verified = None
        if failure is not None:
            self.session.cleanup_error = failure
            self.session.error = self.session.error or failure
            raise failure
