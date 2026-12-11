"""Ensure full archive + authored + retained shader/driver prewarm is current.

Gameplay and benchmarks call `ensure_ready` before launch. Reuse the receipt
when the compiler ID, RADV cooperative-matrix setting, game input paths and
observed shader roster match and the selected driver still has its verified
domains. The host digest checks that the binary stayed unchanged during preparation.
"""
from __future__ import annotations

import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

from run_memory import write_json
from run_owned_process import HostProcess


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_PROFILE = ROOT / "build/profile-rust"
DEFAULT_HOST = ROOT / "target/release/host"
DEFAULT_GAME_ROOT = ROOT.parent / "zelda_pc/build"
RECEIPT_NAME = ".prewarm-ready.json"
RECEIPT_SCHEMA = 2

HEX = re.compile(r"[a-f0-9]{64}\Z")
FIELDS = re.compile(r"\b([a-zA-Z0-9_]+)=([^\s;]+)")
DIAGNOSTIC_ENV_PREFIXES = (
    "ZELDA_FRAME_CAUSAL_",
    "ZELDA_GPU_AUDIT_",
    "ZELDA_VIDEO_AUDIT_",
    "ZELDA_GPU_OPERATION_PROFILE",
)
DIAGNOSTIC_ENV_KEYS = (
    "ZELDA_GPU_MEMORY_AUDIT",
    "ZELDA_NATIVE_PIPELINE_CAPTURE",
    "ZELDA_RGP_PIPELINE_MAP",
    "ZELDA_NATIVE_PRODUCTS_READ_ONLY",
    "ZELDA_REPLAY_CACHE_ONLY",
    "ZELDA_RUN_LIMIT_MS",
)


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def inspect_host(executable: Path, expected: str | None = None, env: dict[str, str] | None = None) -> dict:
    executable = executable.resolve()
    if not executable.is_file() or not os.access(executable, os.X_OK):
        raise ValueError(f"host executable unavailable: {executable}")
    result = subprocess.run(
        [str(executable), "--compiler-id"],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    actual = result.stdout.strip()
    if result.returncode or not HEX.fullmatch(actual):
        raise ValueError(f"host did not report a valid compiler identity: {actual!r}")
    if expected is not None and actual != expected:
        raise ValueError(f"host compiler identity mismatch: expected {expected}, got {actual!r}")
    return dict(path=str(executable), sha256=digest(executable), compiler=actual)


def preparation_env(base_env: dict[str, str] | None = None) -> dict[str, str]:
    """Match live gameplay's RADV config while stripping diagnostic overrides."""
    source = os.environ if base_env is None else base_env
    env = {
        key: value
        for key, value in source.items()
        if key not in DIAGNOSTIC_ENV_KEYS and not key.startswith(DIAGNOSTIC_ENV_PREFIXES)
    }
    env.setdefault("radv_cooperative_matrix2_nv", "true")
    return env


def receipt_path(profile: Path) -> Path:
    return profile.resolve() / "shader-cache" / RECEIPT_NAME


def observed_roster_digest(profile: Path) -> str | None:
    """Pipelines observed live since the last prewarm must be prepared before the next launch."""
    try:
        return hashlib.sha256((profile.resolve() / "shader-cache/native-source/observed-shader-roster.tsv")
                              .read_bytes()).hexdigest()
    except FileNotFoundError:
        return None


def expected_receipt_key(host: dict, game_root: Path, env: dict[str, str], profile: Path) -> dict:
    romfs = (game_root / "oot-update/romfs").resolve()
    exefs_main = (game_root / "oot-update/exefs/main").resolve()
    return dict(
        schema=RECEIPT_SCHEMA,
        compiler=host["compiler"],
        radv_cooperative_matrix2_nv=env.get("radv_cooperative_matrix2_nv", "true"),
        romfs=str(romfs),
        exefs_main=str(exefs_main),
        observed_roster=observed_roster_digest(profile),
    )


def read_matching_receipt(profile: Path, host: dict, game_root: Path, env: dict[str, str]) -> dict | None:
    path = receipt_path(profile)
    if not path.is_file():
        return None
    try:
        data = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return None
    expected = expected_receipt_key(host, game_root, env, profile)
    if not isinstance(data, dict) or not all(data.get(key) == value for key, value in expected.items()):
        return None
    if not all(data.get(key) is True for key in ("archive_ready", "authored_shadow_ready", "retained_ready")):
        return None
    domains = data.get("driver_domains")
    if not isinstance(domains, dict) or domains.keys() != {"compute", "gpl"}:
        return None
    if not all(isinstance(key, str) and HEX.fullmatch(key) for key in domains.values()):
        return None
    checked = subprocess.run(
        [host["path"], "--check-driver-domains", str(profile), *domains.values()],
        cwd=ROOT, env=env, capture_output=True, text=True, timeout=30,
    )
    if checked.returncode:
        if checked.returncode != 2:
            print(f"Prewarm: driver receipt check failed: {checked.stderr.strip()}", file=sys.stderr)
        return None
    return data


def _parse_fields(line: str) -> dict:
    values = dict(FIELDS.findall(line))
    parsed = {}
    for key, value in values.items():
        if value.isdecimal():
            parsed[key] = int(value)
        elif value in ("true", "false"):
            parsed[key] = value == "true"
        else:
            parsed[key] = value
    return parsed


def parse_log_summaries(path: Path) -> tuple[dict, bool]:
    """Parse structured host prewarm markers from one owned stderr log."""
    result: dict = {}
    markers = {
        "archive": "nvn: pipeline preparation ",
        "archive_compute": "nvn: archive driver compute ",
        "archive_gpl": "nvn: archive driver GPL ",
        "static_depth": "nvn.static_depth declarations=",
        "compute": "native.startup compute observed=",
        "graphics": "nvn: graphics startup inventory=",
        "completion": "nvn: offline pipeline preparation finished ",
    }
    reused_domains: list[str] = []
    persisted_domains: list[str] = []
    cancelled = False
    with path.open(errors="replace") as stream:
        for line in stream:
            cancelled |= (
                "offline pipeline preparation cancelled" in line
                or "window closed during offline pipeline preparation" in line
            )
            if line.startswith("native.startup driver domain="):
                fields = _parse_fields(line)
                domain = str(fields.get("domain", ""))
                if fields.get("reused") is True:
                    reused_domains.append(domain)
                if fields.get("persisted") is True:
                    persisted_domains.append(domain)
                if fields.get("reused") is True or fields.get("persisted") is True:
                    result.setdefault("driver_domains", {})[domain] = fields.get("key")
            for kind, marker in markers.items():
                if line.startswith(marker):
                    # Skip the initial PREPARING banner for archive preparation.
                    if kind == "archive" and " PREPARING " in line:
                        continue
                    result[kind] = _parse_fields(line)
    if reused_domains:
        result["reused_domains"] = reused_domains
    if persisted_domains:
        result["persisted_domains"] = persisted_domains
    return result, cancelled


def _wait_owned(process, owner, cancel: Path, state: dict) -> int:
    while process.poll() is None:
        try:
            owner.find()
        except (OSError, RuntimeError, ValueError) as error:
            state["identity_error"] = str(error)
        if state["requested"] and not state["published"]:
            cancel.touch(exist_ok=True)
            state.update(published=True, requested_monotonic_ns=time.monotonic_ns())
            print("Cancellation requested. Waiting for admitted preparation work to retire.",
                  flush=True)
        try:
            process.wait(timeout=0.1)
        except subprocess.TimeoutExpired:
            pass
    return process.returncode


def run_host_pass(
    label: str,
    command: list[str],
    out: Path,
    env: dict[str, str],
    cancel: Path,
    state: dict,
) -> dict:
    """Execute one owned `host --prepare-pipelines` pass and return its receipt."""
    pass_out = out / f"{label}.out"
    pass_err = out / f"{label}.err"
    started = time.monotonic()
    with pass_out.open("wb") as output, pass_err.open("wb") as errors:
        with HostProcess(os.getpid(), command, out) as owner:
            process = subprocess.Popen(
                command,
                cwd=ROOT,
                env=env,
                stdout=output,
                stderr=errors,
                start_new_session=True,
            )
            try:
                try:
                    owner.find()
                except (OSError, RuntimeError, ValueError) as error:
                    state["identity_error"] = str(error)
                returncode = _wait_owned(process, owner, cancel, state)
            finally:
                if process.poll() is None:
                    state["requested"] = True
                    _wait_owned(process, owner, cancel, state)
    qualified_owner = (
        owner.record is None
        or owner.record["pid"] == process.pid
    )
    observed, window_cancelled = parse_log_summaries(pass_err)
    cancelled = state["requested"] or cancel.exists() or window_cancelled
    return dict(
        label=label,
        command=command,
        host_pid=process.pid,
        host_returncode=returncode,
        host_reaped=process.returncode is not None,
        host_identity_qualified=qualified_owner,
        elapsed_seconds=round(time.monotonic() - started, 2),
        cancelled=cancelled,
        observed=observed,
        stderr=str(pass_err),
    )


def prepare_full(
    *,
    executable: Path = DEFAULT_HOST,
    profile: Path = DEFAULT_PROFILE,
    game_root: Path = DEFAULT_GAME_ROOT,
    out: Path | None = None,
    expected_compiler_id: str | None = None,
    base_env: dict[str, str] | None = None,
    force: bool = False,
    on_evidence_dir=None,
) -> dict:
    """Ensure archive + authored static depth + retained driver pipelines are warm.

    A reusable receipt qualifies the launch, not necessarily full coverage.
    Exit 2 from a preparation pass means that some requested work is uncovered.
    """
    profile = profile.resolve()
    executable = executable.resolve()
    game_root = game_root.resolve()
    romfs = (game_root / "oot-update/romfs").resolve()
    exefs_main = (game_root / "oot-update/exefs/main").resolve()
    env = preparation_env(base_env)
    host = inspect_host(executable, expected_compiler_id, env=env)

    if not force:
        existing = read_matching_receipt(profile, host, game_root, env)
        if existing is not None:
            complete = existing.get("coverage_complete") is True
            print(
                f"Prewarm: reusing receipt (coverage={'complete' if complete else 'incomplete'} "
                f"compiler={host['compiler'][:12]} host={host['sha256'][:12]})",
                flush=True,
            )
            return dict(
                schema=RECEIPT_SCHEMA,
                ok=complete,
                status="complete" if complete else "coverage-incomplete",
                reused=True,
                profile=str(profile),
                host=host,
                receipt=existing,
            )

    if not romfs.is_dir():
        raise ValueError(f"romfs directory unavailable: {romfs}")
    if not exefs_main.is_file():
        raise ValueError(f"exefs main binary unavailable: {exefs_main}")

    if out is None:
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
        out = ROOT / "build/diagnostics" / f"pipeline-prep-{stamp}"
    out = out.resolve()
    if out == profile or out.is_relative_to(profile) or profile.is_relative_to(out):
        raise ValueError("offline evidence must be separate from the selected profile")
    out.mkdir(parents=True, exist_ok=True)
    if on_evidence_dir is not None:
        on_evidence_dir(out)

    cancel = out / "cancel"
    state = dict(requested=False, published=False)
    old_handlers = {}

    def request_cancel(_signum, _frame):
        state["requested"] = True

    result = dict(
        schema=RECEIPT_SCHEMA,
        ok=False,
        status="failed",
        reused=False,
        scope="full-archive-and-retained",
        profile=str(profile),
        game_root=str(game_root),
        host=host,
        radv_cooperative_matrix2_nv=env["radv_cooperative_matrix2_nv"],
        started_monotonic_ns=time.monotonic_ns(),
        passes={},
    )
    write_json(out / "run.json", result)

    for signum in (signal.SIGINT, signal.SIGTERM):
        old_handlers[signum] = signal.signal(signum, request_cancel)

    try:
        print(
            f"Prewarm: preparing archive shaders + RADV GPL/compute driver pipelines "
            f"(compiler={host['compiler'][:12]}, host={host['sha256'][:12]}, "
            f"radv_coop_mat2={env['radv_cooperative_matrix2_nv']})...",
            flush=True,
        )
        # Pass 1: Full archive CPU SPIR-V (reused if warm) + RADV compute & GPL stage libraries + authored shading rate.
        archive_cmd = [
            str(executable),
            "--prepare-pipelines",
            str(profile),
            "--archive-romfs",
            str(romfs),
            "--authored-main",
            str(exefs_main),
            "--cancel-file",
            str(cancel),
        ]
        archive_pass = run_host_pass("archive", archive_cmd, out, env, cancel, state)
        result["passes"]["archive"] = archive_pass
        archive_summary = archive_pass["observed"].get("archive") or {}
        archive_ready = (
            not archive_pass["cancelled"]
            and archive_pass["host_identity_qualified"]
            and archive_pass["host_returncode"] in (0, 2)
            and archive_summary.get("native") is True
            and archive_summary.get("compiler") == host["compiler"]
            and archive_summary.get("nominated_driver_domains_ready") is True
        )
        result["archive_ready"] = archive_ready
        print(
            f"Prewarm: archive pass finished in {archive_pass['elapsed_seconds']:.1f}s "
            f"(domains_ready={archive_ready}, sources={archive_summary.get('sources')}, "
            f"stage_reused={archive_summary.get('stage_pass_reused')}, "
            f"authored_r8={archive_summary.get('authored_r8_uint_keep')})",
            flush=True,
        )
        if not archive_ready:
            result["status"] = "cancelled" if archive_pass["cancelled"] else "archive-incomplete"
            return result

        # Pass 2: Authored static depth / shadow pipelines.
        shadow_cmd = [
            str(executable),
            "--prepare-pipelines",
            str(profile),
            "--authored-shadow-main",
            str(exefs_main),
            "--archive-romfs",
            str(romfs),
            "--cancel-file",
            str(cancel),
        ]
        shadow_pass = run_host_pass("authored-shadow", shadow_cmd, out, env, cancel, state)
        result["passes"]["authored_shadow"] = shadow_pass
        shadow_summary = shadow_pass["observed"].get("static_depth") or {}
        shadow_ready = (
            not shadow_pass["cancelled"]
            and shadow_pass["host_identity_qualified"]
            and shadow_pass["host_returncode"] in (0, 2)
            and shadow_summary.get("task_mesh_driver_failed", 0) == 0
        )
        result["authored_shadow_ready"] = shadow_ready
        print(
            f"Prewarm: static-depth pass finished in {shadow_pass['elapsed_seconds']:.1f}s "
            f"(ready={shadow_ready}, indexed_keep={shadow_summary.get('indexed_KEEP_scope_ready')}, "
            f"task_mesh={shadow_summary.get('task_mesh_driver_ready')})",
            flush=True,
        )
        if shadow_pass["cancelled"]:
            result["status"] = "cancelled"
            return result

        # Pass 3: Retained observed runtime-specialized pipelines.
        retained_cmd = [
            str(executable),
            "--prepare-pipelines",
            str(profile),
            "--cancel-file",
            str(cancel),
        ]
        retained_pass = run_host_pass("retained", retained_cmd, out, env, cancel, state)
        result["passes"]["retained"] = retained_pass
        completion = retained_pass["observed"].get("completion") or {}
        retained_ready = (
            not retained_pass["cancelled"]
            and retained_pass["host_identity_qualified"]
            and retained_pass["host_returncode"] in (0, 2)
            and completion.get("native") is True
            and completion.get("compiler") == host["compiler"]
            and completion.get("scope") == "retained"
        )
        retained_complete = (
            retained_ready
            and retained_pass["host_returncode"] == 0
            and completion.get("compute_complete") is True
            and completion.get("graphics_complete") is True
        )
        result["retained_ready"] = retained_ready
        result["retained_complete"] = retained_complete
        print(
            f"Prewarm: retained pass finished in {retained_pass['elapsed_seconds']:.1f}s "
            f"(compute_complete={completion.get('compute_complete')}, "
            f"graphics_complete={completion.get('graphics_complete')})",
            flush=True,
        )
        if retained_pass["cancelled"]:
            result["status"] = "cancelled"
            return result

        same_host = digest(executable) == host["sha256"]
        result["binary_unchanged"] = same_host
        if archive_ready and shadow_ready and retained_ready and same_host and "identity_error" not in state:
            complete = retained_complete and all(
                phase["host_returncode"] == 0 for phase in (archive_pass, shadow_pass)
            )
            receipt = dict(
                **expected_receipt_key(host, game_root, env, profile),
                archive_ready=True,
                driver_domains=archive_pass["observed"].get("driver_domains"),
                authored_shadow_ready=True,
                retained_ready=True,
                retained_complete=retained_complete,
                coverage_complete=complete,
                verified_at_utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                evidence_dir=str(out),
            )
            rpath = receipt_path(profile)
            rpath.parent.mkdir(parents=True, exist_ok=True)
            write_json(rpath, receipt)
            result.update(ok=complete, status="complete" if complete else "coverage-incomplete",
                          receipt=receipt)
        else:
            result["error"] = "one or more prewarm verification checks did not qualify"
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        result["error"] = str(error) or type(error).__name__
    finally:
        for signum, handler in old_handlers.items():
            signal.signal(signum, handler)
        result.update(cancellation=state, finished_monotonic_ns=time.monotonic_ns())
        write_json(out / "result.json", result)

    return result


def ensure_ready(
    *,
    executable: Path = DEFAULT_HOST,
    profile: Path = DEFAULT_PROFILE,
    game_root: Path = DEFAULT_GAME_ROOT,
    env: dict[str, str] | None = None,
    evidence_dir: Path | None = None,
    lock_dir: Path | None = None,
) -> dict:
    """Unconditionally ensure prewarm is valid before any game launch or benchmark.

    Writes `<lock_dir>/prewarm.lock` while active so external watchdogs
    (like `profile_causal.py`) wait patiently instead of timing out during a
    legitimate cold prewarm.
    """
    lock = (lock_dir / "prewarm.lock") if lock_dir is not None else None
    prewarm_out = (evidence_dir / "prewarm") if evidence_dir is not None else None
    if lock is not None:
        lock.write_text(f"{os.getpid()}\n")
    try:
        result = prepare_full(
            executable=executable,
            profile=profile,
            game_root=game_root,
            out=prewarm_out,
            base_env=env,
        )
    finally:
        if lock is not None:
            lock.unlink(missing_ok=True)
    if lock_dir is not None:
        write_json(lock_dir / "prewarm-result.json", result)
    if result["status"] == "coverage-incomplete" and result.get("receipt"):
        print("Prewarm: coverage incomplete. Uncovered pipelines may compile during play.",
              file=sys.stderr, flush=True)
    elif not result.get("ok"):
        raise RuntimeError(
            f"shader/pipeline prewarm failed ({result.get('status')}): "
            f"{result.get('error') or 'see prewarm evidence'}"
        )
    return result
