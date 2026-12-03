"""Canonical selected shader work shared by two independent CPU producers."""
from collections import Counter, deque
from concurrent.futures import FIRST_EXCEPTION, ThreadPoolExecutor, wait
from contextlib import closing
import io
import json
import os
from pathlib import Path
import sqlite3
import stat
import subprocess
import tarfile
import tempfile
import threading
import time

from server_preparation import SetupObsolete
from server_preparation_desktop import Desktop
from server_preparation_packet import CONTROL, CONTROL_BYTES, INPUT, MAX_BYTES, MAX_FILES
from server_preparation_transport import HEX, atomic_text, publish_files, remote_command, safe_destination
from server_producer import ensure
from server_verified_files import VerifiedFiles


BATCH = 512
SERVER_BATCH = 512
SELECTION_LIMIT = 4096
RECORD_LIMIT = 256 * 1024
ARCHIVE_STAGES = {"vertex", "tess_control", "tess_eval", "geometry", "fragment", "compute", "task", "mesh"}


def request_text(request):
    return "".join(f"{key}\t{value}\n" for key, value in request.items())


def receipts(session, command, node, incoming=None):
    with (session.directory / f"{node}-producer.err").open("ab", buffering=0) as errors:
        process = session._spawn(command, stdin=incoming if incoming is not None else subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=errors)
        try:
            while line := process.stdout.readline(RECORD_LIMIT + 1):
                session._check()
                if len(line) > RECORD_LIMIT or not line.endswith(b"\n"):
                    raise ValueError(f"oversize or truncated {node} selected preparation receipt")
                yield json.loads(line)
            if process.wait():
                session._check()
                raise RuntimeError(f"{node} selected producer failed; see {node}-producer.err")
        finally:
            session._reap(process)
            process.stdout.close()


def archive_input(path, name, *, payload=False):
    # Only selected original digests enter a parcel; never transmit a source DB.
    with closing(sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)) as db:
        identity = bytes.fromhex(Path(name).stem)
        row = db.execute(
            "SELECT length(payload), "
            "CASE WHEN ?1 AND length(payload) BETWEEN 104 AND 67108864 THEN payload END "
            "FROM originals WHERE digest=?2",
            (payload, identity),
        ).fetchone()
        if row is None:
            return None
        size, data = row
        if not 104 <= size <= 64 * 1024**2:
            raise ValueError("invalid selected archive original extent")
        if not payload:
            return size
        if not isinstance(data, bytes):
            raise ValueError("invalid selected archive original payload")
        return data


def input_files(source, entries):
    files = {}
    for name in entries:
        if not INPUT.fullmatch(name):
            raise ValueError("selected producer referenced an invalid input")
        db = safe_destination(source, Path("archive-sources.sqlite"))
        size = archive_input(db, name) if name.startswith("originals/") and db.is_file() else None
        path = db if size is not None else safe_destination(source, Path(name))
        meta = path.stat(follow_symlinks=False)
        if not stat.S_ISREG(meta.st_mode):
            raise ValueError(f"selected input is not a regular file: {name}")
        files[name] = (path, meta.st_size if size is None else size, meta.st_dev, meta.st_ino,
                       meta.st_mtime_ns, meta.st_ctime_ns, size is not None)
    return files


def remote_eligible(files):
    return (len(files) + len(CONTROL) <= MAX_FILES
            and sum(row[1] for row in files.values()) <= MAX_BYTES - sum(CONTROL_BYTES.values()))


def packet(request, manifest, files, destination):
    with tarfile.open(fileobj=destination, mode="w", format=tarfile.USTAR_FORMAT) as archive:
        for name, text in (("request.tsv", request_text(request)), ("batch.tsv", manifest)):
            payload = text.encode()
            entry = tarfile.TarInfo(name)
            entry.size = len(payload)
            archive.addfile(entry, io.BytesIO(payload))
        for name, (path, size, dev, inode, modified, changed, keyed) in files.items():
            entry = tarfile.TarInfo(name)
            entry.size = size
            if keyed:
                def check_database():
                    meta = path.stat(follow_symlinks=False)
                    if not stat.S_ISREG(meta.st_mode) or (
                        meta.st_dev, meta.st_ino, meta.st_mtime_ns, meta.st_ctime_ns
                    ) != (dev, inode, modified, changed):
                        raise ValueError("selected archive source owner changed during export")
                check_database()
                payload = archive_input(path, name, payload=True)
                check_database()
                if payload is None or len(payload) != size:
                    raise ValueError("selected original differs from packet admission")
                archive.addfile(entry, io.BytesIO(payload))
                continue
            expected = (size, dev, inode, modified, changed)
            def check(stream):
                meta = os.fstat(stream.fileno())
                if (meta.st_size, meta.st_dev, meta.st_ino, meta.st_mtime_ns, meta.st_ctime_ns) != expected:
                    raise ValueError("selected input changed during packet admission")
            with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as stream:
                check(stream)
                archive.addfile(entry, stream)
                check(stream)
    destination.seek(0)


class Selected:
    def __init__(self, session, request):
        self.session = session
        self.request = request
        self.desktop = Desktop(session)
        self.lock = threading.Lock()
        self.ready = threading.Condition(self.lock)
        self.publish_lock = threading.Lock()
        self.pending = deque()
        self.owners = {}
        self.counts = Counter()
        self.served = Counter()
        self.planned = {}
        self.setup = threading.Event()
        self.plan_done = False
        self.total = 0
        self.active = {"desktop"}
        self.busy = set()
        self.server_verified = False
        self.node_outcomes = {"desktop": Counter(), "server": Counter()}
        self.archive = None
        self.archive_outcomes = {}
        self.status_at = self.journal_sync_at = 0

    def status(self, phase="preparing"):
        session = self.session
        now = time.monotonic()
        if now - self.status_at < 1:
            return
        self.status_at = now
        total = self.archive["sources"] + self.archive.get("asset_candidates", 0) if self.archive is not None else self.total
        session._status(phase, total_jobs=total,
                        completed_jobs=sum(self.counts.values()),
                        desktop_phase="preparing", server_phase=session.progress.get("server_phase", "awaiting eligible work"),
                        live_nodes=len(self.active),
                        desktop_completed_jobs=self.served["desktop"], server_completed_jobs=self.served["server"],
                        **{key + "_completed": self.counts[key] for key in ("compute", "graphics", "candidate", "typed", "unavailable")})

    def record(self, canonical, state, result, node, verified):
        session = self.session
        kind, source, stage = self.owners[canonical]
        detail = result.get("detail")
        fingerprint = result.get("fingerprint")
        files = result.get("files", [])
        if state in ("warm", "ready"):
            if not isinstance(fingerprint, str) or not HEX.fullmatch(fingerprint) or not files:
                raise ValueError("selected producer omitted its checked artifact")
            if any(Path(record["path"]).parts[0] not in ("native-artifacts", "native-eligibility") for record in files):
                raise ValueError("selected producer attempted to publish non-artifact data")
        elif state == "typed":
            if kind != "original" or fingerprint is not None or not files or any(
                    Path(record["path"]).parts[0] != "native-eligibility" for record in files):
                raise ValueError("invalid archive eligibility outcome")
        elif state != "unavailable" or files or fingerprint is not None or not isinstance(detail, str):
            raise ValueError("invalid selected preparation outcome")
        publish_files(session, files, node=node, verified=verified)
        with self.publish_lock:
            entry = dict(canonical=canonical, source=source, node=node, **result)
            if stage is not None:
                entry["archive_stage"] = stage
            self.journal.write(json.dumps(entry) + "\n")
            now = time.monotonic()
            if now - self.journal_sync_at >= 1:
                self.journal.flush()
                os.fsync(self.journal.fileno())
                self.journal_sync_at = now
        with self.lock:
            self.served[node] += 1
            self.node_outcomes[node][state] += 1
            if stage is not None:
                self.archive_outcomes[stage][state] += 1
            outcome = "typed" if state == "typed" else (
                "unavailable" if fingerprint is None else
                ("compute" if stage == "compute" else "graphics") if kind == "original" else kind)
            self.counts[outcome] += 1
            self.status()

    def plan(self, verified):
        session = self.session
        self.desktop.verify()
        self.desktop.verify_active()
        root = session.directory.parent
        archive = root / "archive-request.json"
        if archive.is_file():
            self.archive = json.loads(archive.read_text())
            mode, source = "--plan-archive", Path(self.archive["romfs"])
            evidence = [session.directory / "asset-vertex-plan.json"]
            lines = None
            session._status("desktop-discovery")
        else:
            mode, source = "--plan-selected", root / "selection.tsv"
            evidence = []
            lines = source.read_text().splitlines()
            if not 0 < len(lines) <= SELECTION_LIMIT:
                raise ValueError("selected preparation needs from 1 to 4096 exact request records")
        observed = root / "observed-requests.json"
        captured = json.loads(observed.read_text()) if self.archive is None and observed.is_file() else None
        if captured is not None and lines != [
            f"{row['kind']}\t{row['record']}" for row in captured["requests"]
        ]:
            raise ValueError("selected manifest differs from its observed request roster")
        command = self.desktop.command([
            session.cpu_executable, mode, session.directory / "request.tsv", source, *evidence])
        events = receipts(session, command, "desktop")
        if self.archive is not None:
            header = next(events, {})
            roster = header.get("archive_roster", "")
            stages = header.get("stages")
            if (not isinstance(roster, str) or not HEX.fullmatch(roster)
                    or type(header.get("sources")) is not int or header["sources"] <= 0
                    or type(header.get("programs")) is not int or header["programs"] <= 0
                    or not isinstance(stages, dict) or not stages.keys() <= ARCHIVE_STAGES
                    or any(not isinstance(row, dict) or set(row) != {"declarations", "sources"}
                           or type(row["declarations"]) is not int or type(row["sources"]) is not int
                           or not 0 < row["sources"] <= row["declarations"] for row in stages.values())
                    or sum(row["sources"] for row in stages.values()) != header["sources"]):
                raise ValueError("archive producer did not identify its checked declaration roster")
            if self.archive["expected_roster"] not in (None, roster):
                raise ValueError("archive roster no longer matches the interrupted run")
            self.archive.update(header)
            self.archive_outcomes = {stage: Counter() for stage in stages}
            atomic_text(session.directory / "archive-roster.json", json.dumps(header) + "\n")
            expected = header["sources"]
        else:
            expected = len(lines)
        with (session.directory / "selected-plan.jsonl").open("x", buffering=1) as ledger:
            index = 0
            for event in events:
                if self.archive is not None and "asset_candidates" in event:
                    count = event["asset_candidates"]
                    identity = event.get("asset_roster", "")
                    if (set(event) != {"asset_candidates", "asset_roster"} or "asset_candidates" in self.archive
                            or type(count) is not int or count < 0
                            or not isinstance(identity, str) or not HEX.fullmatch(identity)):
                        raise ValueError("invalid asset vertex candidate roster")
                    if self.archive.get("expected_asset_roster") not in (None, identity):
                        raise ValueError("asset candidate roster no longer matches the interrupted run")
                    self.archive["asset_candidates"] = count
                    atomic_text(session.directory / "asset-candidate-roster.json", json.dumps(event) + "\n")
                    expected += count
                    continue
                if index >= expected or event["index"] != index:
                    raise ValueError("selected producer input ordering differs")
                line = event.pop("request") if lines is None else lines[index]
                if captured is not None and event["state"] != "unavailable":
                    proof = captured["requests"][index]
                    if event["source"] != proof["source"]:
                        raise ValueError("checked source differs from the original observed request")
                    if captured["compiler"] == self.request["compiler"] and event["canonical"] != proof["executable"]:
                        raise ValueError(f"same-compiler device projection differs from live demand: {line}")
                ledger.write(json.dumps(dict(request=line, **event)) + "\n")
                self.admit(index, line, event, verified)
                index += 1
            os.fsync(ledger.fileno())
        if len(self.planned) != expected or (self.archive is not None and "asset_candidates" not in self.archive):
            raise ValueError("selected producer did not qualify every exact request")
        with self.ready:
            self.plan_done = True
            self.ready.notify_all()

    def admit(self, index, line, event, verified):
        session = self.session
        state = event["state"]
        kind = line.split("\t", 1)[0]
        stage = event.get("archive_stage")
        if (kind == "original") != (stage is not None) or (
                stage is not None and stage not in self.archive_outcomes):
            raise ValueError("selected archive source lacks its declared stage")
        self.planned[index] = state
        with self.ready:
            if event["state"] == "unavailable":
                if stage is not None:
                    self.archive_outcomes[stage]["unavailable"] += 1
                self.counts["unavailable"] += 1
                self.total += 1
                self.status()
                return
            canonical, source = event["canonical"], event["source"]
            if not HEX.fullmatch(canonical) or not HEX.fullmatch(source):
                raise ValueError("invalid canonical shader plan identity")
            if state == "alias":
                if self.owners[canonical] != (kind, source, stage):
                    raise ValueError("canonical shader alias differs from its owner")
                return
            if state not in ("warm", "cold", "typed") or canonical in self.owners:
                raise ValueError("conflicting selected shader owner")
            self.owners[canonical] = (kind, source, stage)
            self.total += 1
            if state == "cold":
                while len(self.pending) >= 4 * BATCH:
                    session._check()
                    self.ready.wait(0.25)
                self.pending.append((canonical, line, input_files(session.source_root, event["inputs"])))
                self.ready.notify_all()
            self.status()
        if state in ("warm", "typed"):
            result = {key: event[key] for key in ("state", "fingerprint", "files") if key in event}
            self.record(canonical, state, result, "desktop", verified)

    def claim(self, node):
        with self.ready:
            batch_cap = SERVER_BATCH if node == "server" else BATCH
            while True:
                self.session._check()
                limit = batch_cap
                shared = set()
                if node == "server" or "server" in self.active:
                    shared = {job[0] for job in self.pending if remote_eligible(job[2])}
                if self.pending and (node == "desktop" or shared):
                    break
                if self.plan_done:
                    self.active.discard(node)
                    if node == "desktop" and "server" not in self.active:
                        # No unclaimed or local in-flight work remains. Cancel
                        # only setup, never a verified node's accepted batch.
                        self.setup.set()
                    self.ready.notify_all()
                    return [], {}
                self.ready.wait(0.25)
            other = "server" if node == "desktop" else "desktop"
            idle_peer = other in self.active and other not in self.busy
            # Partition the work already available when both nodes can take it.
            # A sole shared job is immediately claimable; no fill-to-publish cut.
            if idle_peer and len(shared) > 1:
                limit = min(batch_cap, (len(shared) + 1) // 2)
            items, files = [], {}
            file_count = 0
            file_bytes = 0
            max_files = MAX_FILES - len(CONTROL)
            max_bytes = MAX_BYTES - sum(CONTROL_BYTES.values())
            shared_claimed = 0
            remaining = deque()
            for job in self.pending:
                if len(items) == batch_cap:
                    remaining.append(job)
                    continue
                canonical, _, inputs = job
                in_shared = canonical in shared
                if in_shared and shared_claimed == limit:
                    remaining.append(job)
                    continue
                if node == "server":
                    add_count = 0
                    add_bytes = 0
                    for name, row in inputs.items():
                        if name not in files:
                            add_count += 1
                            add_bytes += row[1]
                    if file_count + add_count > max_files or file_bytes + add_bytes > max_bytes:
                        remaining.append(job)
                        continue
                    file_count += add_count
                    file_bytes += add_bytes
                items.append(job)
                files.update(inputs)
                shared_claimed += in_shared
            self.pending = remaining
            self.busy.add(node)
            self.ready.notify_all()
            return items, files

    def await_server_work(self):
        # Only a cache miss can reach a server build. Don't start one for a
        # warm or exhausted selection, and don't reserve a job while it builds.
        with self.ready:
            while True:
                self.session._check(self.setup)
                if any(remote_eligible(job[2]) for job in self.pending):
                    return
                if self.plan_done:
                    raise SetupObsolete()
                self.ready.wait(0.25)

    def run_node(self, node):
        session = self.session
        if node == "server":
            try:
                identity, revision, source, base = session._open_remote(self.request, self.setup)
                ensure(session, identity, revision, source, base, self.setup, self.await_server_work)
                with self.ready:
                    self.server_verified = True
                    session._check(self.setup)
                    self.active.add("server")
                    session._status("preparing", server_phase="preparing")
                    self.ready.notify_all()
            except SetupObsolete:
                session._cancel_remote()
                if session.cleanup_error:
                    raise session.cleanup_error
                session._status("preparing", server_phase="not needed")
                return
        with closing(VerifiedFiles(session.source_root)) as verified:
            while True:
                session._check()
                jobs, files = self.claim(node)
                if not jobs:
                    return
                try:
                    self.run_batch(node, jobs, files, verified)
                finally:
                    with self.ready:
                        self.busy.remove(node)
                        self.ready.notify_all()

    def run_batch(self, node, jobs, files, verified):
        session = self.session
        expected = {canonical for canonical, _, _ in jobs}
        manifest = "".join(f"{canonical}\t{line}\n" for canonical, line, _ in jobs)
        with tempfile.TemporaryDirectory(prefix="selected-", dir=session.directory) as tmp:
            if node == "server":
                request = self.request | {"source_root": session.remote_cache + "/native-source"}
                command = session._owned_command(remote_command(
                    ["python3", session.remote + "/packet.py", session.remote]))
                with tempfile.TemporaryFile(dir=tmp) as packed:
                    packet(request, manifest, files, packed)
                    self.consume_batch(command, node, packed, expected, verified)
            else:
                path = Path(tmp) / "batch.tsv"
                path.write_text(manifest)
                command = self.desktop.command([
                    session.cpu_executable, "--compile-selected", session.directory / "request.tsv", path])
                self.consume_batch(command, node, None, expected, verified)

    def consume_batch(self, command, node, incoming, expected, verified):
        for event in receipts(self.session, command, node, incoming):
            canonical = event.pop("canonical")
            if canonical not in expected:
                raise ValueError("selected producer returned duplicate or unowned work")
            self.record(canonical, event["state"], event, node, verified)
            expected.remove(canonical)
        if expected:
            raise ValueError("selected producer exited without all owned results")

    def run(self):
        with (self.session.directory / "selected-outcomes.jsonl").open("x", buffering=1) as journal:
            self.journal = journal
            try:
                self.distribute()
            finally:
                journal.flush()
                os.fsync(journal.fileno())

    def distribute(self):
        session = self.session
        session._status("desktop-producer-check")
        def plan():
            with closing(VerifiedFiles(session.source_root)) as verified:
                self.plan(verified)
        with ThreadPoolExecutor(max_workers=3) as pool:
            nodes = {"desktop": pool.submit(self.run_node, "desktop")}
            if not session.desktop_only:
                nodes["server"] = pool.submit(self.run_node, "server")
            planner = pool.submit(plan)
            done, _ = wait([planner, *nodes.values()], return_when=FIRST_EXCEPTION)
            for future in done:
                if future.exception() is not None:
                    if not (session.directory / "cancelled").exists():
                        session.error = future.exception()
                    session.stop.set()
                    with self.ready:
                        self.ready.notify_all()
                    session._cancel_remote()
                    self.desktop.close()
                    future.result()
        if self.pending or sum(self.counts.values()) != self.total:
            raise ValueError("not all selected canonical work has an outcome")
        archive_stages = None
        if self.archive is not None:
            archive_stages = {}
            for stage, declared in self.archive["stages"].items():
                outcomes = self.archive_outcomes[stage]
                if sum(outcomes.values()) != declared["sources"]:
                    raise ValueError(f"archive source outcomes differ from declared {stage} roster")
                archive_stages[stage] = dict(declared, reused_products=outcomes["warm"],
                    new_products=outcomes["ready"], requires_runtime_specialization=outcomes["typed"],
                    unavailable_sources=outcomes["unavailable"])
        for name in nodes:
            session.node_reports[name] = dict(completed_jobs=self.served[name],
                verified=name == "desktop" or self.server_verified,
                outcomes=dict(self.node_outcomes[name]))
        session._status("offline-finished", selection_ready=not self.counts["unavailable"],
                        selected_requests=len(self.planned), canonical_jobs=len(self.owners),
                        completed_jobs=self.total, unavailable_jobs=self.counts["unavailable"],
                        archive_sources=None if self.archive is None else self.archive["sources"],
                        archive_programs=None if self.archive is None else self.archive["programs"],
                        archive_stages=archive_stages,
                        runtime_specialization_enumerated=False if self.archive is not None else None,
                        typed_sources=self.counts["typed"], compute_products=self.counts["compute"],
                        graphics_products=self.counts["graphics"],
                        asset_candidates=None if self.archive is None else self.archive["asset_candidates"],
                        candidate_products=self.counts["candidate"],
                        coverage_scope="archive-sources-and-asset-vertex" if self.archive is not None else "selected-observed-requests",
                        whole_title_ready=False)

    def close(self):
        self.desktop.close()
