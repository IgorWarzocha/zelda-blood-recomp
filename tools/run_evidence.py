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


def native_code_identity(library, receipt):
    with library.open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest()
    companion = library.with_suffix(".so.hot-rx") if library.suffix == ".so" else None
    identity = dict(path=str(library), sha256=sha, hot_rx_sidecar=(
        str(companion) if companion and companion.is_file() else None))
    if receipt is None:
        return identity
    receipt = receipt.resolve(strict=True)
    product = json.loads(receipt.read_text())
    linked = product.get("linked", {})
    if (product.get("schema") != 1 or product.get("backend") != "rust-native"
            or linked.get("sha256") != sha):
        raise ValueError(f"not the matching Rust-native execution product: {receipt}")
    notes = subprocess.check_output(["readelf", "-nW", library], text=True, timeout=10)
    build_ids = re.findall(r"\bBuild ID: ([0-9a-f]+)", notes)
    if build_ids != [linked.get("build_id")]:
        raise ValueError(f"guest library build ID does not match {receipt}")
    identity["product"] = dict(receipt=str(receipt), backend=product["backend"],
                               build_id=build_ids[0], manifest=product["manifest"],
                               execution_revision=product["execution_revision"])
    if capture := product.get("native_capture"):
        identity["product"]["native_capture"] = capture
    if layout := product.get("text_layout"):
        identity["product"]["text_layout"] = layout
    return identity


def prepare_slice_capture(native, env, out):
    """Only a verified diagnostic product gets this run's private output name."""
    env.pop("ZELDA_SLICE_RECEIPT", None)
    product = native.get("product", {})
    if not product.get("native_capture"):
        return None
    env["ZELDA_SLICE_RECEIPT"] = str(out / "native-slice.private.bin")
    return dict(build_id=product["build_id"], sha256=native["sha256"],
                selector=product["native_capture"])


def finish_slice_capture(out, capture, launch_ns, end_ns, input_a3_ns):
    if capture is None:
        return
    path = out / "native-slice.private.bin"
    capture.update(launch_monotonic_ns=launch_ns, end_monotonic_ns=end_ns,
                   input_a3_release_monotonic_ns=input_a3_ns,
                   record_sha256=(hashlib.sha256(path.read_bytes()).hexdigest()
                                  if path.is_file() and path.stat().st_size == 88 else None))
    (out / "native-slice-run.private.json").write_text(json.dumps(capture, indent=2) + "\n")


def binary_identity(binary, expected, env):
    with binary.open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest()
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
    return dict(path=str(binary), sha256=sha,
                expected_compiler_id=expected, actual_compiler_id=actual,
                compiler_probe_error=error,
                compiler_id_verified=(actual == expected) if expected else None)


def environment(inherited, delay=0, *,
                gpu_operation_profile=False, gpu_operation_causal_profile=False,
                gpu_memory_audit=False):
    if gpu_operation_causal_profile and not gpu_operation_profile:
        raise ValueError("causal GPU operation profiling requires GPU operation profiling")
    capture_prefixes = ("ZELDA_FRAME_CAUSAL_", "ZELDA_GPU_AUDIT_",
                        "ZELDA_VIDEO_AUDIT_", "ZELDA_GPU_OPERATION_PROFILE")
    env = {key: value for key, value in inherited.items()
           if key != "ZELDA_GPU_MEMORY_AUDIT" and not key.startswith(capture_prefixes)}
    if gpu_memory_audit:
        env["ZELDA_GPU_MEMORY_AUDIT"] = "1"
    if gpu_operation_profile:
        env.update(ZELDA_GPU_OPERATION_PROFILE="1",
                   ZELDA_GPU_OPERATION_PROFILE_AFTER_PRESENT="1",
                   ZELDA_GPU_OPERATION_PROFILE_AFTER_MS=str(int(delay * 1000)),
                   ZELDA_GPU_OPERATION_PROFILE_DURATION_MS="60000")
    if gpu_operation_causal_profile:
        env["ZELDA_GPU_OPERATION_PROFILE_CAUSAL"] = "1"
    return env


def finish(out, gate, mode, returncode, timed_out, interrupted, budget_stopped=False,
           kill_escalated=False, incomplete_route=False):
    debugger = out / "gdb.txt"
    # GDB stacks can be large; signal/exit markers are all the runner interprets.
    fault, exited = None, False
    if debugger.exists():
        with debugger.open(errors="replace") as stream:
            for line in stream:
                found = re.search(r"received signal (SIG\w+)", line)
                if found:
                    fault = found[1]
                exited |= bool(re.search(r"\[Inferior .* exited", line))
    manual = read_json(out / "manual-interrupt.json")
    intentional = fault == "SIGINT" and (interrupted or bool(
        manual.get("pid") and manual.get("reason")))
    incomplete = debugger.exists() and not fault and not exited
    display_error = read_json(out / "display-result.json").get("receipt_error")
    status = ("visual-failure" if gate.failure else "timeout" if timed_out else
              "budget-stop-unresponsive" if budget_stopped and kill_escalated else
              "process-error" if kill_escalated or display_error else
              "captured-interrupt" if intentional else "crash" if fault else
              "incomplete-debugger" if incomplete else
              "budget-complete" if budget_stopped and returncode == -15 else
              "process-error" if returncode not in (0, 124) else "ended")
    if incomplete_route and status in ("ended", "budget-complete"):
        status = "input-route-incomplete"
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
                    load_transition=stages.get("load-transition-observed"),
                    post_input_visual=stages.get("post-input-visual-return"),
                    gameplay="unverified", forest="unverified",
                    dpm_restore=dpm.get("restored", "pending/unknown") if dpm else "not-run",
                    acceptance="unverified", artifacts=str(out))
    (out / "verification.json").write_text(json.dumps(evidence, indent=2))
    lines = [f"Verification: {out}", f"Revision: {evidence['revision']}",
             f"Build: {evidence['build']}; process: {evidence['process']}",
             f"Release compiler identity: {(evidence['executable'] or {}).get('compiler_id_verified') if (evidence['executable'] or {}).get('expected_compiler_id') else 'unverified'}",
             f"Guest present: {'observed' if evidence['first_present'] else 'not observed'}; "
             f"nonblank window: {'observed' if evidence['nonblank_window'] else 'not observed'}",
             f"Post-input visual return: {evidence['post_input_visual']['image'] if evidence['post_input_visual'] else 'not observed'}",
             f"Rendered Load transition: {'observed' if evidence['load_transition'] else 'not observed'}",
             "Gameplay / forest / 60 FPS acceptance: UNVERIFIED",
             f"DPM restoration: {evidence['dpm_restore']}"]
    (out / "verification.txt").write_text("\n".join(lines) + "\n")
    return evidence
