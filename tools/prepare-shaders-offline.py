#!/usr/bin/env python3
"""Show desktop/server offline shader preparation in the native loading window.

Prepare the checked game's source declarations and asset-proved vertex variants.
Use --from-run to prepare exact requests observed by a finished game run.
Both CPUs take bounded batches using the desktop device facts.
Exit 2 means the chosen coverage is incomplete.
To recover a former full-history run, attach to its existing receipts instead
of replaying it; already published artifacts remain in the ordinary store.
Use --desktop-only for one computer. No game, Vulkan device or live service starts.
Use --attach RUN for an existing job, or --headless for explicit automation.
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import time

from server_preparation import Cancelled, Session
from server_preparation_transport import HEX, atomic_text, parse_request
from offline_preparation_ui import Controller, Window, register
from observed_shader_selection import select
import run_resources


ROOT = Path(__file__).resolve().parents[1]


def configure_selection(args):
    if args.resume_run:
        prior = args.resume_run.resolve(strict=True)
        request = prior / "request.tsv"
        facts, _ = parse_request(request, None)
        archive = prior / "archive-request.json"
        if facts["scope"] != "known" or not (archive.is_file() or (prior / "selection.tsv").is_file()):
            raise ValueError("historical archive runs are not replayed; nominate observed requests instead")
        if (args.request_tsv is not None or args.expected_compiler_id not in (None, facts["compiler"])):
            raise ValueError("resume uses its frozen device facts and compiler")
        args.request_tsv = request
        args.expected_compiler_id = facts["compiler"]
        if archive.is_file():
            if args.romfs is not None:
                raise ValueError("resume uses its frozen archive backing")
            args.romfs = Path(json.loads(archive.read_text())["romfs"])
            roster = prior / "shader-server/archive-roster.json"
            args.archive_roster = json.loads(roster.read_text())["archive_roster"] if roster.is_file() else None
            candidates = prior / "shader-server/asset-candidate-roster.json"
            args.asset_roster = json.loads(candidates.read_text())["asset_roster"] if candidates.is_file() else None
        else:
            args.selection = prior / "selection.tsv"
            observed = prior / "observed-requests.json"
            if observed.is_file():
                args.observed = json.loads(observed.read_text())
    if not all((args.request_tsv, args.expected_compiler_id, args.out)):
        raise ValueError("requires --request-tsv, --expected-compiler-id and --out")
    if args.from_run is not None:
        if args.romfs is not None:
            raise ValueError("--romfs applies only to automatic archive preparation")
        _, source = parse_request(args.request_tsv, None)
        args.selection, compiler, requests = select(
            args.from_run, source.parent.parent)
        args.observed = dict(run=str(args.from_run.resolve()), compiler=compiler, requests=requests)
        return
    if args.selection is None:
        args.romfs = (args.romfs or ROOT.parent / "zelda_pc/build/oot-update/romfs").resolve(strict=True)
        return
    if args.romfs is not None:
        raise ValueError("--romfs applies only to automatic archive preparation")
    with args.selection.open("rb") as stream:
        raw = stream.read(4096 * 192 + 1)
    if not 0 < len(raw) <= 4096 * 192:
        raise ValueError("selected request manifest exceeds its size bound")
    lines = raw.decode("ascii").splitlines()
    grammar = r"(?:graphics\t[0-9a-f]{64}|compute\t[0-9a-f]{16}\.compute)"
    if not 0 < len(lines) <= 4096 or any(not re.fullmatch(grammar, row) for row in lines):
        raise ValueError("selection needs 1–4096 graphics SHA256 or compute 16hex.compute rows")
    if len(set(lines)) != len(lines):
        raise ValueError("selection repeats an exact observed request")
    args.selection = "\n".join(lines) + "\n"


def run(args):
    request, source = parse_request(args.request_tsv, None)
    if source.parent.name != "shader-cache":
        raise ValueError("offline selection requires a native profile shader cache")
    captured_compiler = request["compiler"]
    if not HEX.fullmatch(args.expected_compiler_id):
        raise ValueError("expected compiler identity must be 64 lowercase hex digits")
    request.update(scope="known", compiler=args.expected_compiler_id)
    out = args.out.resolve()
    if out == source or out.is_relative_to(source) or source.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the shader source cache")
    out.mkdir(parents=True, exist_ok=False)
    run_resources.register_evidence(out)
    selected = out / "request.tsv"
    archive = args.selection is None
    if archive:
        atomic_text(out / "archive-request.json", json.dumps(dict(
            romfs=str(args.romfs), expected_roster=getattr(args, "archive_roster", None),
            expected_asset_roster=getattr(args, "asset_roster", None))) + "\n")
    else:
        atomic_text(out / "selection.tsv", args.selection)
        if getattr(args, "observed", None) is not None:
            atomic_text(out / "observed-requests.json", json.dumps(args.observed) + "\n")
    atomic_text(selected, "".join(f"{key}\t{value}\n" for key, value in request.items()))
    parse_request(selected, args.expected_compiler_id)
    session = Session(ROOT, out, args.server, args.expected_compiler_id,
                      cpu_limit=args.cpu_limit,
                      producer_revision=args.producer_revision,
                      desktop_only=args.desktop_only, cpu_executable=args.cpu_executable)
    report = dict(ok=False, compiler=request["compiler"], scope="archive-sources" if archive else "known",
                  target_route=request["target_route"],
                  source_root=str(source), placement="desktop-only" if args.desktop_only else "desktop-and-server-offline",
                  captured_compiler=captured_compiler,
                  captured_request_sha256=hashlib.sha256(args.request_tsv.read_bytes()).hexdigest(),
                  gameplay_verified=False, local_startup_validation="required")
    window = Window(out, args.ui_executable, args.headless)
    register(out)
    try:
        flags = os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW
        with os.fdopen(os.open(source.parent.parent / "native-profile.lock", flags, 0o600), "r+b") as lease:
            try:
                fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise RuntimeError("gameplay or preparation already owns the selected profile") from error
            window.start()
            with session:
                # Publish last: the worker may proceed as soon as this file appears.
                atomic_text(session.directory / "request.tsv", selected.read_text())
                while not session.completed:
                    window.check()
                    if session.stop.is_set():
                        raise Cancelled()
                    session.poll()
                    time.sleep(0.05)
                session.poll()
            session.poll()
        ready = session.progress["selection_ready"]
        report.update(ok=ready, producer_completed=True, lease_released=True,
                      status=("archive-preparation-ready" if archive else "selection-ready") if ready else "coverage-incomplete",
                      whole_title_ready=False,
                      **{key: session.progress.get(key) for key in (
                          "completed_jobs", "selected_requests", "canonical_jobs",
                          "unavailable_jobs", "coverage_scope", "archive_sources", "archive_programs",
                          "archive_stages", "runtime_specialization_enumerated",
                          "typed_sources", "compute_products", "graphics_products",
                          "asset_candidates", "candidate_products")})
        revision = session.directory / "source-revision"
        report["producer_revision"] = revision.read_text().strip() if revision.exists() else None
    except (Cancelled, KeyboardInterrupt):
        session.close()
        report.update(status="cancelled", error="Cancelled")
    except (OSError, RuntimeError, ValueError) as error:
        session.close()
        report["status"] = "failed"
        report["error"] = str(error) or type(error).__name__
    finally:
        window.close()
    report["lease_released"] = session.closed and session.lease_released and session.cleanup_error is None
    if session.cleanup_error is not None:
        report["cleanup_error"] = str(session.cleanup_error)
    if session.error is not None:
        report.update(status="failed", error=str(session.error))
    report.setdefault("completed_jobs", session.progress.get("completed_jobs", 0))
    report["nodes"] = session.node_reports
    atomic_text(out / "result.json", json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 2 if report.get("producer_completed") else 1


def attach(args):
    run = args.attach.resolve()
    if not (run / "shader-server").is_dir():
        raise ValueError("attachment requires an existing offline preparation directory")
    controller = Controller(run, args.controller_pid)
    if not (run / "result.json").exists() and controller.pid is None:
        raise ValueError("active pre-GUI attachment needs --controller-pid for cancellation ownership")
    window = Window(run, args.ui_executable, args.headless)
    try:
        window.start()
        print(f"Attached preparation window: {run}; existing producer unchanged", flush=True)
        window.wait(controller)
    except Cancelled:
        # A real native close already published cancellation intent. Forward it
        # even if it arrived during startup, then observe controller cleanup.
        window.close()
        controller.poll()
        print("Shader preparation cancellation requested; waiting for cleanup", flush=True)
        try:
            window.wait(controller)
        except KeyboardInterrupt:
            print("Loading window detached; cancellation remains requested", flush=True)
        return 1
    except KeyboardInterrupt:
        print("Loading window detached; existing offline preparation continues", flush=True)
    finally:
        window.close()
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--attach", type=Path, help="show an existing offline run without starting or restarting its producer")
    parser.add_argument("--controller-pid", type=int, help="verified pre-GUI controller PID for existing-run cancellation")
    parser.add_argument("--headless", action="store_true", help="explicit automation mode without a loading window")
    parser.add_argument("--ui-executable", type=Path, default=ROOT / "target/release/host")
    parser.add_argument("--request-tsv", type=Path)
    parser.add_argument("--romfs", type=Path, help="prepared game RomFS for the default archive-source scope")
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument("--selection", type=Path,
                           help="TSV: graphics SHA256 or compute 16hex.compute, one exact observed request per row")
    selection.add_argument("--from-run", type=Path,
                           help="prepare the bounded exact demand roster of a finished run on this profile")
    selection.add_argument("--resume-run", type=Path,
                           help="retry an interrupted selected run using its frozen device facts and selection")
    parser.add_argument("--producer-revision",
                        help="complete committed producer revision; requires an existing verified binary, never rebuilds")
    parser.add_argument("--expected-compiler-id")
    parser.add_argument("--out", type=Path, help="fresh offline evidence directory")
    parser.add_argument("--server", default="server", help="offline CPU producer SSH alias")
    parser.add_argument("--desktop-only", action="store_true", help="prepare on this computer without connecting to the server")
    parser.add_argument("--cpu-executable", type=Path,
                        help="matching prebuilt desktop producer; default builds the workspace producer")
    parser.add_argument("--cpu-limit", type=int, default=75)
    options = parser.parse_args()
    if options.attach:
        sys.exit(attach(options))
    scoped_status = run_resources.enter(options.cpu_limit, entrypoint=__file__)
    if scoped_status is not None:
        sys.exit(scoped_status)
    try:
        configure_selection(options)
    except (OSError, ValueError, KeyError) as error:
        parser.error(str(error))
    sys.exit(run(options))
