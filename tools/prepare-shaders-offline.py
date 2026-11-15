#!/usr/bin/env python3
"""Precompile CPU shader artifacts on the server, then release it before playing.

Discover the current whole-title archive inventory and compile source-eligible
compute plus every fully specified retained compute/graphics request. An actual
captured request supplies source paths, optimiser policy and device facts, not
the work scope. Graphics additionally needs actual per-stage subgroup widths and
the sampled capacity limit. Exit 2 means artifacts were retained but coverage is
incomplete. No game, Vulkan device or live service is started.
"""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import time

from server_preparation import Session
from server_preparation_transport import HEX, atomic_text, parse_request


ROOT = Path(__file__).resolve().parents[1]


def run(args):
    request, source = parse_request(args.request_tsv, None)
    captured_compiler = request["compiler"]
    if not HEX.fullmatch(args.expected_compiler_id):
        raise ValueError("expected compiler identity must be 64 lowercase hex digits")
    if (args.graphics_subgroups is None) != (args.sampled_capacity_limit is None):
        raise ValueError("supply both graphics subgroup widths and sampled capacity limit")
    if args.graphics_subgroups is not None:
        request.update(graphics_subgroups=args.graphics_subgroups,
                       sampled_capacity_limit=str(args.sampled_capacity_limit))
    if not {"graphics_subgroups", "sampled_capacity_limit"} <= request.keys():
        raise ValueError("whole-title preparation needs actual execution-device graphics subgroup widths and sampled capacity limit")
    request.update(version="6", scope="archive", compiler=args.expected_compiler_id)
    out = args.out.resolve()
    if out == source or out.is_relative_to(source) or source.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the shader source cache")
    out.mkdir(parents=True, exist_ok=False)
    selected = out / "request.tsv"
    atomic_text(selected, "".join(f"{key}\t{value}\n" for key, value in request.items()))
    parse_request(selected, args.expected_compiler_id)
    session = Session(ROOT, out, args.server, args.expected_compiler_id,
                      game_root=args.game_root.resolve(), cpu_limit=args.cpu_limit)
    report = dict(ok=False, compiler=request["compiler"], scope=request["scope"],
                  source_root=str(source), placement="server-offline-only",
                  captured_compiler=captured_compiler,
                  captured_request_sha256=hashlib.sha256(args.request_tsv.read_bytes()).hexdigest(),
                  gameplay_verified=False, local_startup_validation="required")
    try:
        with session:
            # Publish last: the worker may proceed as soon as this file appears.
            atomic_text(session.directory / "request.tsv", selected.read_text())
            while not session.completed:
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
                          "declared_programs", "declared_stages", "unresolved_declarations")})
        report["producer_revision"] = (session.directory / "source-revision").read_text().strip()
    except (OSError, RuntimeError, ValueError, KeyboardInterrupt) as error:
        report["error"] = str(error) or type(error).__name__
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 2 if report.get("producer_completed") else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--request-tsv", type=Path, required=True)
    parser.add_argument("--graphics-subgroups", help="actual V,TC,TE,G,F,C,T,M subgroup widths, comma-separated; zero means unsupported")
    parser.add_argument("--sampled-capacity-limit", type=int, help="actual graphics sampled-capacity limit; zero selects exact descriptor fallback")
    parser.add_argument("--expected-compiler-id", required=True)
    parser.add_argument("--out", type=Path, required=True, help="fresh offline evidence directory")
    parser.add_argument("--server", default="server", help="offline CPU producer SSH alias")
    parser.add_argument("--game-root", type=Path, default=ROOT.parent / "zelda_pc/build")
    parser.add_argument("--cpu-limit", type=int, default=75)
    sys.exit(run(parser.parse_args()))
