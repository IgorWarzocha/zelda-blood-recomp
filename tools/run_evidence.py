"""Normal real-game capture policy and explicit verification outcomes."""
import json
import re
import hashlib
import os
import stat
import subprocess

from diagnostics._shared import read_json


def select_profile(root, explicit):
    if explicit is None:
        return (root / "build/profile-rust").resolve()
    profile = explicit.resolve(strict=True)
    info = profile.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("--profile requires an existing directory owned by you with no group or other access")
    return profile


def binary_identity(binary, expected, env):
    digest = hashlib.sha256()
    with binary.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            digest.update(chunk)
    actual = None
    error = None
    if expected:
        try:
            probe = subprocess.run([str(binary), "--compiler-id"], env=env,
                                   capture_output=True, check=True, text=True, timeout=5)
            actual = probe.stdout.strip()
            if not re.fullmatch("[0-9a-f]{64}", actual):
                actual = None
                error = "release executable returned an invalid compiler identity"
        except (OSError, subprocess.SubprocessError) as exc:
            error = str(exc)
    return dict(path=str(binary), sha256=digest.hexdigest(),
                expected_compiler_id=expected, actual_compiler_id=actual,
                compiler_probe_error=error,
                compiler_id_verified=(actual == expected) if expected else None)


def environment(inherited, delay=0, *,
                gpu_operation_profile=True, gpu_operation_causal_profile=False,
                gpu_memory_audit=False):
    if gpu_operation_causal_profile and not gpu_operation_profile:
        raise ValueError("causal GPU operation profiling requires GPU operation profiling")
    optimize = inherited.get("ZELDA_NATIVE_SPIRV_OPTIMIZE", "1")
    if optimize not in ("0", "1"):
        raise ValueError("ZELDA_NATIVE_SPIRV_OPTIMIZE must be 0 or 1")
    env = {key: value for key, value in inherited.items() if not key.startswith((
        "ZELDA_FRAME_CAUSAL_", "ZELDA_GPU_AUDIT_", "ZELDA_VIDEO_AUDIT_",
        "ZELDA_GPU_OPERATION_PROFILE"))}
    env.update(ZELDA_NATIVE_SPIRV_OPTIMIZE=optimize,
               ZELDA_GPU_MEMORY_AUDIT="1" if gpu_memory_audit else "0", ZELDA_CPU_STATS="1",
               ZELDA_GPU_OPERATION_PROFILE="1" if gpu_operation_profile else "0",
               ZELDA_GPU_OPERATION_PROFILE_CAUSAL="1" if gpu_operation_causal_profile else "0",
               ZELDA_GPU_OPERATION_PROFILE_AFTER_PRESENT="1",
               ZELDA_GPU_OPERATION_PROFILE_AFTER_MS=str(int(delay * 1000)),
               ZELDA_GPU_OPERATION_PROFILE_DURATION_MS="60000")
    return env


def finish(out, gate, mode, returncode, timed_out, interrupted, budget_stopped=False,
           kill_escalated=False):
    debugger = out / "gdb.txt"
    # GDB stacks can be large; signal/exit markers are all the runner interprets.
    fault, exited = None, False
    if mode == "load" and debugger.exists():
        with debugger.open(errors="replace") as stream:
            for line in stream:
                found = re.search(r"received signal (SIG\w+)", line)
                if found:
                    fault = found[1]
                exited |= bool(re.search(r"\[Inferior .* exited", line))
    manual = read_json(out / "manual-interrupt.json")
    intentional = fault == "SIGINT" and (interrupted or bool(
        manual.get("pid") and manual.get("reason")))
    incomplete = mode == "load" and not fault and not exited
    status = ("visual-failure" if gate.failure else "timeout" if timed_out else
              "captured-interrupt" if intentional else "crash" if fault else
              "incomplete-debugger" if incomplete else
              "budget-stop-unresponsive" if budget_stopped and kill_escalated and returncode == -9 else
              "budget-complete" if budget_stopped and returncode == -15 else
              "process-error" if returncode not in (0, 124) else "ended")
    result = dict(status=status, runner_exit=returncode, signal=fault,
                  outcome=gate.failure["reason"] if gate.failure else status,
                  intentional_interrupt=intentional, runner_escalated_stop=kill_escalated, gameplay_verified=False,
                  forest_verified=False,
                  boundary="Process, counters and nonblank pixels do not verify gameplay")
    (out / "result.json").write_text(json.dumps(result, indent=2))
    verification(out)
    return result, 0 if status in ("ended", "captured-interrupt", "budget-complete") else 1


def verification(out):
    manifest = read_json(out / "run.json")
    build = read_json(out / "build-result.json")
    result = read_json(out / "result.json")
    events = []
    path = out / "checkpoints.jsonl"
    if path.exists():
        events = [json.loads(line) for line in path.read_text().splitlines()]
    stages = {event["stage"]: event for event in events}
    dpm = read_json(out / "gpu-dpm-comparison.json")
    evidence = dict(revision=manifest.get("revision"),
                    native_code=manifest.get("native_code"),
                    executable=manifest.get("executable"),
                    build="passed" if build.get("exit_code") == 0 else
                          "failed" if build else "unknown" if manifest.get("build_requested") else "not-run",
                    process=result.get("status", "unknown"),
                    first_present=stages.get("first-guest-present"),
                    nonblank_window=stages.get("video-nonblank-observed"),
                    gameplay="unverified", forest="unverified",
                    dpm_restore=dpm.get("restored", "pending/unknown") if dpm else "not-run",
                    acceptance="unverified", artifacts=str(out))
    (out / "verification.json").write_text(json.dumps(evidence, indent=2))
    lines = [f"Verification: {out}", f"Revision: {evidence['revision']}",
             f"Build: {evidence['build']}; process: {evidence['process']}",
             f"Release compiler identity: {(evidence['executable'] or {}).get('compiler_id_verified') if (evidence['executable'] or {}).get('expected_compiler_id') else 'unverified'}",
             f"Guest present: {'observed' if evidence['first_present'] else 'not observed'}; "
             f"nonblank window: {'observed' if evidence['nonblank_window'] else 'not observed'}",
             "Gameplay / forest / 60 FPS acceptance: UNVERIFIED",
             f"DPM restoration: {evidence['dpm_restore']}"]
    (out / "verification.txt").write_text("\n".join(lines) + "\n")
    return evidence
