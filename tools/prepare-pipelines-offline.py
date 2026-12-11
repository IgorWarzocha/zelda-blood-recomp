#!/usr/bin/env python3
"""Prepare full archive + authored + retained native pipelines without running the game.

Zero-flag default:
    python3 tools/prepare-pipelines-offline.py

Defaults to `build/profile-rust`, `target/release/host`, `../zelda_pc/build`,
`radv_cooperative_matrix2_nv=true`, and uncapped CPU (`--cpu-limit 100`).
Auto-reads the host's `--compiler-id` and prepares:
  1. Archive CPU SPIR-V (reused if warm) + all RADV archive compute & GPL stage
     libraries + authored shading-rate outputs (`--archive-romfs`, `--authored-main`).
  2. Authored static depth / shadow pipelines (`--authored-shadow-main`).
  3. Retained observed runtime-specialized pipelines.

A reusable launch receipt in `<profile>/shader-cache/.prewarm-ready.json` can
still have incomplete coverage. In that case this command exits with code 2.
Pass `--from-run <run_dir>` for targeted diagnostic preparation of a single run.
"""
import argparse
import datetime
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

import run_prewarm
import run_resources
from run_memory import write_json
from run_owned_process import HostProcess
from observed_shader_selection import select_pipelines


ROOT = Path(__file__).resolve().parents[1]


def run_selected(args):
    """Targeted diagnostic mode: prepare only exact pipelines observed in `--from-run`."""
    profile = args.profile.resolve()
    executable = args.host.resolve()
    out = args.out.resolve()
    if out == profile or out.is_relative_to(profile) or profile.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the selected profile")
    env = run_prewarm.preparation_env(os.environ)
    host = run_prewarm.inspect_host(executable, args.expected_compiler_id, env=env)
    out.mkdir(parents=True, exist_ok=True)
    run_resources.register_evidence(out)

    result = dict(
        schema=1,
        ok=False,
        status="failed",
        scope="selected-native-pipelines",
        profile=str(profile),
        gameplay_verified=False,
        whole_title_coverage=False,
        started_monotonic_ns=time.monotonic_ns(),
    )
    cancel = out / "cancel"
    state = dict(requested=False, published=False)
    old_handlers = {}

    def request_cancel(_signum, _frame):
        state["requested"] = True

    try:
        selection, captured = select_pipelines(args.from_run, profile)
        (out / "selection.tsv").write_text(selection)
        command = [
            str(executable),
            "--prepare-pipelines",
            str(profile),
            "--cancel-file",
            str(cancel),
            "--selection",
            str(out / "selection.tsv"),
        ]
        result.update(
            host=host,
            command=command,
            captured=captured,
            resources=run_resources.settings(args.cpu_limit),
        )
        write_json(out / "run.json", result)
        for signum in (signal.SIGINT, signal.SIGTERM):
            old_handlers[signum] = signal.signal(signum, request_cancel)
        pass_result = run_prewarm.run_host_pass("host", command, out, env, cancel, state)
        result.update(
            host_pid=pass_result["host_pid"],
            host_returncode=pass_result["host_returncode"],
            host_reaped=pass_result["host_reaped"],
            host_identity_qualified=pass_result["host_identity_qualified"],
            observed=pass_result["observed"],
        )
        completion = pass_result["observed"].get("completion")
        checked = (
            completion is not None
            and completion.get("native") is True
            and completion.get("compiler") == host["compiler"]
            and completion.get("scope") == "selected"
            and type(completion.get("compute_complete")) is bool
            and type(completion.get("graphics_complete")) is bool
        )
        same_host = run_prewarm.digest(executable) == host["sha256"]
        cancelled = pass_result["cancelled"]
        complete = checked and all(
            completion[key] for key in ("compute_complete", "graphics_complete")
        )
        status = pass_result["host_returncode"]
        result.update(
            cancelled=cancelled,
            binary_unchanged=same_host,
            selected_scope_complete=bool(
                complete
                and status == 0
                and same_host
                and not cancelled
                and pass_result["host_identity_qualified"]
                and "identity_error" not in state
            ),
        )
        if cancelled:
            result["status"] = "cancelled"
        elif (
            checked
            and same_host
            and pass_result["host_identity_qualified"]
            and "identity_error" not in state
            and status == (0 if complete else 2)
        ):
            result.update(
                ok=bool(complete),
                status="complete" if complete else "coverage-incomplete",
            )
        else:
            result["error"] = "host exit, compiler, binary or completion receipt did not qualify"
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        result["error"] = str(error) or type(error).__name__
    finally:
        for signum, handler in old_handlers.items():
            signal.signal(signum, handler)
        result.update(cancellation=state, finished_monotonic_ns=time.monotonic_ns())
        write_json(out / "result.json", result)
    print(json.dumps(result, indent=2), flush=True)
    return 0 if result["ok"] else 2 if result["status"] == "coverage-incomplete" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--profile",
        type=Path,
        default=run_prewarm.DEFAULT_PROFILE,
        help="profile directory (default: build/profile-rust)",
    )
    parser.add_argument(
        "--host",
        type=Path,
        default=run_prewarm.DEFAULT_HOST,
        help="matching prebuilt native host (default: target/release/host)",
    )
    parser.add_argument(
        "--game-root",
        type=Path,
        default=run_prewarm.DEFAULT_GAME_ROOT,
        help="staged game root containing oot-update/exefs and oot-update/romfs (default: ../zelda_pc/build)",
    )
    parser.add_argument(
        "--expected-compiler-id",
        help="optional 64-hex compiler ID check (default: auto-read from host --compiler-id)",
    )
    parser.add_argument(
        "--out",
        type=Path,
        help="diagnostics output directory (default: build/diagnostics/pipeline-prep-<timestamp>)",
    )
    parser.add_argument(
        "--from-run",
        type=Path,
        help="diagnostic override: prepare only exact requests observed in this finished run",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="run preparation passes even if the receipt matches the current inputs",
    )
    parser.add_argument("--cpu-limit", type=int, default=100)
    args = parser.parse_args()
    if args.expected_compiler_id and not run_prewarm.HEX.fullmatch(args.expected_compiler_id):
        parser.error("--expected-compiler-id must be 64 lowercase hex digits")
    if args.out is None:
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
        args.out = ROOT / "build/diagnostics" / f"pipeline-prep-{stamp}"
    status = run_resources.enter(args.cpu_limit, entrypoint=__file__)
    if status is not None:
        return status
    try:
        if args.from_run is not None:
            return run_selected(args)
        result = run_prewarm.prepare_full(
            executable=args.host,
            profile=args.profile,
            game_root=args.game_root,
            out=args.out,
            expected_compiler_id=args.expected_compiler_id,
            force=args.force,
            on_evidence_dir=run_resources.register_evidence,
        )
        print(json.dumps(result, indent=2), flush=True)
        return 0 if result["ok"] else 2 if result["status"] == "coverage-incomplete" else 1
    except (OSError, ValueError, RuntimeError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
