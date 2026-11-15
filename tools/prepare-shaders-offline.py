#!/usr/bin/env python3
"""Precompile CPU shader artifacts on the server, then release it before playing.

Use an actual captured request TSV and its source-files.tsv for known scope.
The compiler identity, optimiser policy and all five execution-device facts
must match the intended game. No game, Vulkan device or live service is started.
The next local game startup validates and consumes the ordinary artifact store.
"""
import argparse
import json
from pathlib import Path
import shutil
import sys
import time

from server_preparation import Session
from server_preparation_transport import atomic_text, parse_request


ROOT = Path(__file__).resolve().parents[1]


def run(args):
    request, source = parse_request(args.request_tsv, args.expected_compiler_id)
    manifest = args.source_files or args.request_tsv.with_name("source-files.tsv")
    if request["scope"] == "known" and not manifest.is_file():
        raise ValueError("known offline preparation requires its exact source-files.tsv")
    out = args.out.resolve()
    if out == source or out.is_relative_to(source) or source.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the shader source cache")
    out.mkdir(parents=True, exist_ok=False)
    session = Session(ROOT, out, args.server, args.expected_compiler_id,
                      game_root=args.game_root.resolve(), cpu_limit=args.cpu_limit)
    report = dict(ok=False, compiler=request["compiler"], scope=request["scope"],
                  source_root=str(source), placement="server-offline-only",
                  gameplay_verified=False, local_startup_validation="required")
    try:
        with session:
            if request["scope"] == "known":
                shutil.copyfile(manifest, session.directory / "source-files.tsv")
            # Publish last: the worker may proceed as soon as this file appears.
            atomic_text(session.directory / "request.tsv", args.request_tsv.read_text())
            while not session.completed:
                session.poll()
                time.sleep(0.05)
            session.poll()
        session.poll()
        report.update(ok=True, lease_released=True,
                      completed_jobs=session.progress.get("completed_jobs", 0))
    except (OSError, RuntimeError, ValueError, KeyboardInterrupt) as error:
        report["error"] = str(error) or type(error).__name__
    (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--request-tsv", type=Path, required=True)
    parser.add_argument("--source-files", type=Path,
                        help="exact known-request manifest, default beside request TSV")
    parser.add_argument("--expected-compiler-id", required=True)
    parser.add_argument("--out", type=Path, required=True, help="fresh offline evidence directory")
    parser.add_argument("--server", default="server", help="offline CPU producer SSH alias")
    parser.add_argument("--game-root", type=Path, default=ROOT.parent / "zelda_pc/build")
    parser.add_argument("--cpu-limit", type=int, default=75)
    sys.exit(run(parser.parse_args()))
