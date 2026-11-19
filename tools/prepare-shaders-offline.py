#!/usr/bin/env python3
"""Show desktop/server offline shader preparation in the native loading window.

Discover the current whole-title archive inventory and compile source-eligible
compute plus every fully specified retained compute/graphics request. An actual
captured request supplies source paths, optimiser policy and device facts, not
the work scope. Graphics additionally needs actual per-stage subgroup widths and
the sampled capacity limit. Exit 2 means artifacts were retained but coverage is
incomplete. Both machines share 5000-job chunks, each capped at 75% aggregate CPU.
Use --desktop-only for one computer. No game, Vulkan device or live service starts.
Use --attach RUN for an existing job, or --headless for explicit automation.
"""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import time

from server_preparation import Cancelled, Session
from server_preparation_transport import HEX, atomic_text, parse_request
from offline_preparation_ui import Controller, Window, register
from server_preparation_resume import configure
import run_resources


ROOT = Path(__file__).resolve().parents[1]


def run(args, resume=None):
    request, source = parse_request(args.request_tsv, None)
    captured_compiler = request["compiler"]
    if not HEX.fullmatch(args.expected_compiler_id):
        raise ValueError("expected compiler identity must be 64 lowercase hex digits")
    if (args.graphics_subgroups is None) != (args.sampled_capacity_limit is None):
        raise ValueError("supply both graphics subgroup widths and sampled capacity limit")
    if args.graphics_subgroups is not None:
        if request.get("target_route") == "native":
            raise ValueError("native exact target facts must come from the desktop capture")
        request.update(graphics_subgroups=args.graphics_subgroups,
                       sampled_capacity_limit=str(args.sampled_capacity_limit))
    if not {"graphics_subgroups", "sampled_capacity_limit"} <= request.keys():
        raise ValueError("whole-title preparation needs actual execution-device graphics subgroup widths and sampled capacity limit")
    request.update(version=request["version"] if request["version"] == "7" else "6",
                   scope="archive", compiler=args.expected_compiler_id)
    out = args.out.resolve()
    if out == source or out.is_relative_to(source) or source.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the shader source cache")
    out.mkdir(parents=True, exist_ok=False)
    run_resources.register_evidence(out)
    selected = out / "request.tsv"
    atomic_text(selected, "".join(f"{key}\t{value}\n" for key, value in request.items()))
    parse_request(selected, args.expected_compiler_id)
    session = Session(ROOT, out, args.server, args.expected_compiler_id,
                      game_root=args.game_root.resolve(), cpu_limit=args.cpu_limit,
                      producer_revision=args.producer_revision, resume=resume,
                      desktop_only=args.desktop_only, cpu_executable=args.cpu_executable)
    report = dict(ok=False, compiler=request["compiler"], scope=request["scope"],
                  target_route=request.get("target_route", "legacy"),
                  source_root=str(source), placement="desktop-only" if args.desktop_only else "desktop-and-server-offline",
                  captured_compiler=captured_compiler,
                  captured_request_sha256=hashlib.sha256(args.request_tsv.read_bytes()).hexdigest(),
                  gameplay_verified=False, local_startup_validation="required")
    if resume is not None:
        atomic_text(out / "resume.json", json.dumps(resume.report(), indent=2) + "\n")
    window = Window(out, args.ui_executable, args.headless)
    register(out)
    try:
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
        ready = session.progress.get("whole_title_ready", False)
        report.update(ok=ready, producer_completed=True, lease_released=True,
                      status="whole-title-ready" if ready else "coverage-incomplete",
                      whole_title_ready=ready,
                      **{key: session.progress.get(key) for key in (
                          "completed_jobs", "graphics_artifacts", "generic_graphics_artifacts",
                          "candidate_artifacts", "candidate_cache_hits",
                          "declared_programs", "declared_stages", "unresolved_declarations")})
        revision = session.directory / "source-revision"
        report["producer_revision"] = revision.read_text().strip() if revision.exists() else None
    except (Cancelled, KeyboardInterrupt):
        session.close()
        report.update(status="cancelled", error="Cancelled")
    except (OSError, RuntimeError, ValueError) as error:
        session.close()
        report["status"] = "failed"
        report["error"] = str(error) or type(error).__name__
    report["lease_released"] = session.closed and session.lease_released and session.cleanup_error is None
    if session.cleanup_error is not None:
        report["cleanup_error"] = str(session.cleanup_error)
    if session.error is not None:
        report.update(status="failed", error=str(session.error))
    if resume is not None:
        report.update(resume.report())
    report["nodes"] = session.node_reports
    atomic_text(out / "result.json", json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    try:
        window.wait()
    finally:
        window.close()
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
    parser.add_argument("--resume-run", type=Path,
                        help="revalidate and finish an interrupted run's exact request using its verified cached producer")
    parser.add_argument("--producer-revision",
                        help="complete committed producer revision; requires an existing verified binary, never rebuilds")
    parser.add_argument("--graphics-subgroups", help="actual V,TC,TE,G,F,C,T,M subgroup widths, comma-separated; zero means unsupported")
    parser.add_argument("--sampled-capacity-limit", type=int, help="actual graphics sampled-capacity limit; zero selects exact descriptor fallback")
    parser.add_argument("--expected-compiler-id")
    parser.add_argument("--out", type=Path, help="fresh offline evidence directory")
    parser.add_argument("--server", default="server", help="offline CPU producer SSH alias")
    parser.add_argument("--desktop-only", action="store_true", help="prepare on this computer without connecting to the server")
    parser.add_argument("--cpu-executable", type=Path, default=ROOT / "target/release/prepare-shaders",
                        help="matching desktop offline CPU producer")
    parser.add_argument("--game-root", type=Path, default=ROOT.parent / "zelda_pc/build")
    parser.add_argument("--cpu-limit", type=int, default=75)
    options = parser.parse_args()
    if options.attach:
        sys.exit(attach(options))
    scoped_status = run_resources.enter(options.cpu_limit, entrypoint=__file__)
    if scoped_status is not None:
        sys.exit(scoped_status)
    try:
        resume = configure(options)
    except (OSError, ValueError, KeyError) as error:
        parser.error(str(error))
    if options.request_tsv is None or options.expected_compiler_id is None or options.out is None:
        parser.error("a new run requires --request-tsv, --expected-compiler-id and --out")
    sys.exit(run(options, resume))
