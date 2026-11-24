#!/usr/bin/env python3
"""One <=30s real captured cold batch on igor-server, through production transport.

Run once with frozen baseline --tools-root, then once with candidate --tools-root
and --compare baseline/result.json. Select --workers for a sizing comparison.
Both use the same --producer, --source-root,
--jobs-json and captured --request-tsv. Setup and Rust validation are timed
separately. This loopback transport comparison does not measure desktop latency.
Inputs and outputs stay in fresh owned directories. No durable cache is cleared.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import threading
import time


TARGET = ("compute_subgroup_size", "dynamic_offsets", "cooperative_matrix",
          "preserved_float16", "denorm_flush_32")
HEX = re.compile(r"[0-9a-f]{64}\Z")


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def copy_closure(root, destination, job, request, transport):
    """ColdRequest::native_files, with full source/spec validation left to Rust."""
    token = job["token"]
    if not HEX.fullmatch(token) or type(job["code_bytes"]) is not int or job["code_bytes"] <= 0:
        raise ValueError("invalid captured cold request")
    files = {}

    def read(name, bound):
        path = transport.safe_destination(root, transport.relative_path(name))
        if not path.is_file():
            raise ValueError("captured source is not a regular file: " + name)
        with path.open("rb") as stream:
            data = stream.read(bound + 1)
        if len(data) > bound:
            raise ValueError("oversize captured source: " + name)
        files[name] = data
        return data

    record = read(f"native-cold-requests/{token}.request", 1024 * 1024)
    if (len(record) < 109 or record[:8] != b"TKNJOB01"
            or record[8:72] != request["compiler"].encode()
            or hashlib.sha256(record).hexdigest() != token):
        raise ValueError("captured ColdRequest identity/header mismatch")
    if request["optimize"] != "1" or record[76] != 1:
        raise ValueError("captured ColdRequest requires optimize=1; unoptimized requests are no longer supported")
    source = record[77:109]
    if source.hex() != job["attempts"][-1]["source"]:
        raise ValueError("captured source differs from recorded worker")
    pending, seen = [source], set()
    while pending:
        identity = pending.pop()
        if identity in seen:
            raise ValueError("cyclic captured source links")
        seen.add(identity)
        link = read(f"native-direct/{identity.hex()}.origin", 136)
        if (len(link) != 136 or link[:8] != b"TKNDIR02" or link[8:40] != identity
                or hashlib.sha256(link[:104]).digest() != link[104:]):
            raise ValueError("captured source link identity/checksum mismatch")
        read(f"originals/{link[40:72].hex()}.source", 64 * 1024 * 1024)
        if link[72:104] != bytes(32):
            pending.append(link[72:104])
        if len(files) > 32 or sum(map(len, files.values())) > 64 * 1024 * 1024:
            raise ValueError("captured source closure exceeds transport bound")
    for name, data in files.items():
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        if target.exists() and target.read_bytes() != data:
            raise ValueError("captured immutable source changed")
        target.write_bytes(data)
    return sorted(files)


def validate(session, producer, target, jobs, results, transport):
    artifacts = session.source_root / "native-artifacts"
    before = {path.stem: digest(path) for path in artifacts.glob("*.spv-cache")}
    if len(before) != len(jobs):
        raise ValueError("transported artifact count differs from captured requests")
    for job in jobs:
        token = job["token"]
        command = transport.remote_command([
            "env", "-u", "ZELDA_NATIVE_PREP_STREAM",
            producer,
            "--native-preparation-job", str(session.source_root), "exact-record", token, *target, "-"])
        error_path = session.directory / (token + ".validation.err")
        with error_path.open("xb") as errors:
            child = session._spawn(session._owned_command(command), stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=errors)
            try:
                reply, _ = child.communicate(timeout=5)
                if child.returncode:
                    raise RuntimeError("Rust artifact validation failed; see " + str(error_path))
            finally:
                session._reap(child)
        parts = reply.decode("ascii").strip().split("\t")
        if (len(parts) != 3 or parts[0] != "artifact" or any(not HEX.fullmatch(p) for p in parts[1:])
                or parts[1] != results[token]["fingerprint"] or parts[2] not in before):
            raise ValueError("validated producer fingerprint/key differs from transported result")
        diagnostics = error_path.read_text()
        if "native.artifact_compile begin" in diagnostics or "artifact rejected" in diagnostics:
            raise ValueError("artifact validation attempted recompilation")
        path = artifacts / (parts[2] + ".spv-cache")
        if digest(path) != before[parts[2]]:
            raise ValueError("artifact validation changed the received file")
        results[token].update(key=parts[2], artifact_sha256=before[parts[2]], artifact_bytes=path.stat().st_size)


def run(args):
    if socket.gethostname().split(".")[0] != "igor-server":
        raise ValueError("captured transport comparison must run on igor-server")
    tools_root = args.tools_root.resolve()
    modules = tools_root / "tools" if (tools_root / "tools").is_dir() else tools_root
    if not (modules / "server_preparation.py").is_file():
        raise ValueError("selected tools root lacks production server_preparation.py")
    sys.path.insert(0, str(modules))
    import server_preparation as preparation
    import server_preparation_setup as setup
    import server_preparation_transport as transport
    import server_cold as cold
    from benchmark_cold_resources import Resources

    output = args.out.resolve()
    output.mkdir(parents=True, exist_ok=False)
    source = output / "native-source"
    source.mkdir()
    captured = json.loads(args.jobs_json.read_text())
    jobs = captured["jobs"]
    if not 4 <= len(jobs) <= 32 or len({job["token"] for job in jobs}) != len(jobs):
        raise ValueError("select four to 32 distinct real captured requests")
    request_path = output / "request.tsv"
    original = args.request_tsv.read_text()
    request_path.write_text("\n".join("source_root\t" + str(source) if line.startswith("source_root\t")
                                     else line for line in original.splitlines()) + "\n")
    request, _ = transport.parse_request(request_path, None, recorded_exact=True)
    target = [request[key] for key in TARGET]
    if request["version"] == "9":
        target.append(request["shader_fma"])
    previous = json.loads(args.compare.read_text()) if args.compare else None
    report = dict(version=1, ok=False, source_run=captured["source_run"], tools_root=str(tools_root),
                  producer_sha256=digest(args.producer), jobs_sha256=digest(args.jobs_json),
                  captured_request_sha256=digest(args.request_tsv), target=target, results={})
    report["tools_sha256"] = {path.name: digest(path) for path in sorted(modules.glob("server_*.py"))}
    report["transport_scope"] = "igor-server SSH loopback; desktop network latency excluded"
    if previous and (not previous["ok"] or any(previous[key] != report[key] for key in
                    ("producer_sha256", "jobs_sha256", "captured_request_sha256", "target"))):
        raise ValueError("comparison must use the same validated captured workload and frozen producer")
    session = preparation.Session(tools_root, output, args.server, request["compiler"],
                                  cold_workers=args.workers)
    timer = None
    try:
        setup_at = time.monotonic()
        session.directory.mkdir()
        session.source_root = source
        session.remote_root = str(args.remote_root.resolve())
        session.remote = f"{session.remote_root}/{request['compiler']}/runs/{session.token}"
        session.remote_cache = session.remote + "/cache"
        if (args.source_root.resolve().is_relative_to(args.remote_root.resolve())
                or args.remote_root.resolve().is_relative_to(args.source_root.resolve())):
            raise ValueError("benchmark remote root must be separate from the durable source cache")
        # The source closure is staged locally; production serve performs the
        # measured transfer into an empty producer cache after the timer starts.
        staged = output / "pending-live-cold"
        staged.mkdir()
        for job in jobs:
            files = copy_closure(args.source_root.resolve(), source, job, request, transport)
            manifest = f"root\t{source}\nargs\t" + "\t".join(target) + f"\nbytes\t{job['code_bytes']}\n"
            manifest += "".join(f"file\t{name}\n" for name in files)
            path = staged / (job["token"] + ".request")
            path.write_text(manifest)
            cold.parse(path, source)
        session.ssh(transport.remote_command(["python3", "-c",
                    "import socket; assert socket.gethostname().split('.')[0] == 'igor-server'"]))
        session.ssh("mkdir -p " + transport.remote_command([session.remote_cache + "/native-source"]))
        for name, destination in (("server_preparation_remote.py", "helper.py"),
                                  ("cpu_envelope.py", "cpu_envelope.py"),
                                  ("server_cold_remote.py", "cold.py"),
                                  ("server_cold_budget.py", "server_cold_budget.py")):
            helper = modules / name
            if helper.exists():
                setup.mirror(session, [str(helper), args.server + ":" + session.remote + "/" + destination])
        setup.mirror(session, ["-p", str(args.producer.resolve()),
                              args.server + ":" + session.remote + "/prepare-shaders"])
        session._acquire_lease()
        report["workers"] = dict(requested=args.workers,
                                 quota_floor=session.remote_cpus * session.cpu_limit // 100,
                                 configured=min(args.workers, session.remote_cpus * session.cpu_limit // 100))
        resources = Resources(session)
        shutil.copyfile(request_path, session.directory / "request.tsv")
        report["setup_ms"] = round((time.monotonic() - setup_at) * 1000, 3)

        def serve():
            try:
                cold.serve(session, request)
            except preparation.Cancelled:
                pass
            except Exception as error:
                session.error = error

        worker = threading.Thread(target=serve, name="captured-cold-transport")
        live = session.directory / "live-cold"
        spent = previous["elapsed_ms"] + previous["validation_ms"] if previous else 0
        budget = min(args.seconds, (60000 - spent) / 1000)
        if budget <= 0:
            raise ValueError("comparison has exhausted its 60 second timed budget")
        timer = threading.Timer(budget, session.stop.set)
        started = time.monotonic()
        timer.start()
        staged.rename(live)
        worker.start()
        session.thread = worker
        while len(report["results"]) < len(jobs):
            resources.sample((time.monotonic() - started) * 1000)
            session.poll()
            if session.stop.is_set():
                raise TimeoutError("captured transport exceeded its timed budget")
            for job in jobs:
                token = job["token"]
                path = live / (token + ".outcome")
                if token in report["results"] or not path.exists():
                    continue
                parts = path.read_text().strip().split("\t")
                if len(parts) != 2 or parts[0] != "artifact" or not HEX.fullmatch(parts[1]):
                    raise RuntimeError("captured request failed: " + path.read_text().strip())
                report["results"][token] = dict(fingerprint=parts[1], completed_ms=round((time.monotonic() - started) * 1000, 3))
            session.stop.wait(0.005)
        report["elapsed_ms"] = round((time.monotonic() - started) * 1000, 3)
        report["resources"] = resources.finish(output, live, jobs)
        report["jobs_per_second"] = len(jobs) * 1000 / report["elapsed_ms"]
        timer.cancel()
        validation_at = time.monotonic()
        timer = threading.Timer(min(10, max(0, (60000 - spent - report["elapsed_ms"]) / 1000)),
                                session.stop.set)
        timer.start()
        while session.progress.get("live_completed") != len(jobs):
            session._check()
            session.stop.wait(0.005)
        validate(session, session.remote + "/prepare-shaders", target, jobs, report["results"], transport)
        report["validation_ms"] = round((time.monotonic() - validation_at) * 1000, 3)
        compiles = sum((live / (job["token"] + ".err")).read_text().count("native.artifact_compile begin") for job in jobs)
        report["counts"] = dict(requests=len(jobs), artifacts=len(report["results"]), validated=len(report["results"]), compiles=compiles)
        if compiles != len(jobs):
            raise ValueError("isolated batch did not compile each captured request exactly once")
        if previous:
            keys = ("fingerprint", "key", "artifact_sha256", "artifact_bytes")
            if (previous["counts"] != report["counts"] or set(previous["results"]) != set(report["results"])
                    or any(previous["results"][token][key] != result[key]
                           for token, result in report["results"].items() for key in keys)):
                raise ValueError("baseline/candidate validated artifacts or result counts differ")
            report["comparison"] = dict(baseline_ms=previous["elapsed_ms"], speedup=previous["elapsed_ms"] / report["elapsed_ms"])
        session.completed = True
        report["ok"] = True
    except BaseException as error:
        report["error"] = f"{type(error).__name__}: {error}"
    finally:
        if timer:
            timer.cancel()
        try:
            session.close()
        except Exception as error:
            report.update(ok=False, error=f"transport cleanup failed: {error}")
        if session.error is not None:
            report.update(ok=False, error=str(session.error))
        (output / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("tools-root", "source-root", "producer", "remote-root", "jobs-json", "request-tsv", "out"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--server", default="server")
    parser.add_argument("--seconds", type=float, default=30)
    parser.add_argument("--compare", type=Path)
    parser.add_argument("--workers", type=int, default=8,
                        help="exact worker bound, further limited by the production CPU quota")
    options = parser.parse_args()
    if not 0 < options.seconds <= 30:
        parser.error("each timed batch must be bounded to at most 30 seconds")
    sys.exit(run(options))
