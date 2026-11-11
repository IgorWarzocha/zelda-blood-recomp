#!/usr/bin/env python3
"""One retained native pipeline before/after comparison, with a hard total budget."""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import struct
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
CONTROL_BYTES = 0x880  # shader::CONTROL_BYTES; Rust ingestion validates the copy.


def copy_file(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)


def portable_source(payload):
    if len(payload) < 24 or payload[:4] != b"TKSI":
        raise ValueError("unsupported captured input header")
    _, version, _, length, c1_length, answers = struct.unpack_from("<6I", payload)
    if version not in (1, 2) or len(payload) != 24 + answers + CONTROL_BYTES + length + c1_length:
        raise ValueError("unsupported captured input spans")
    at = 24 + answers
    control, code = payload[at:at + CONTROL_BYTES], payload[at + CONTROL_BYTES:at + CONTROL_BYTES + length]
    if control[0x858:0x860] != b"DKRBANK1":
        return None
    return hashlib.sha256(b"".join(struct.pack("<Q", len(data)) + data for data in (control, code))).hexdigest()


def snapshot(source, target):
    """Copy exact requests plus only their actual native producers, not all archives."""
    target.mkdir(parents=True)
    for path in source.iterdir():
        if path.is_file():
            copy_file(path, target / path.name)
    for name in ("in", "variants", "graphics-recipes"):
        shutil.copytree(source / name, target / name)
    portable = set()
    for path in (target / "in").glob("*.in"):
        key = portable_source(path.read_bytes())
        if key:
            portable.add(key)
    for path in (target / "variants").glob("*.variant"):
        data = path.read_bytes()
        if data[:8] != b"TKVAR001" or hashlib.sha256(data[:-32]).digest() != data[-32:]:
            raise ValueError(f"invalid actual variant checksum: {path}")
        key = portable_source(data[40:-32])
        if key:
            portable.add(key)
    native = source / "native-source"
    originals = set()
    for key in sorted(portable):
        directory = native / "provenance" / key
        links = list(directory.glob("*.origin"))
        if not links:
            raise ValueError(f"actual captured native source lost its provenance: {directory}")
        for path in links:
            data = path.read_bytes()
            if len(data) != 104 or data[:8] != b"TKNOP001" or hashlib.sha256(data[:-32]).digest() != data[-32:]:
                raise ValueError(f"invalid actual producer link: {path}")
            if data[8:40].hex() != key:
                raise ValueError(f"producer source mismatch: {path}")
            originals.add(data[40:72].hex())
            copy_file(path, target / "native-source" / "provenance" / key / path.name)
    for key in sorted(originals):
        copy_file(native / "originals" / f"{key}.source", target / "native-source" / "originals" / f"{key}.source")
    # Preserve existing current lowering outputs for these exact producers in
    # every retained compiler namespace. No compiler identity is guessed here.
    for directory in native.iterdir():
        if directory.is_dir() and re.fullmatch(r"[0-9a-f]{64}", directory.name):
            for key in originals:
                path = directory / f"{key}.native"
                if path.is_file():
                    copy_file(path, target / "native-source" / directory.name / path.name)
    return dict(portable_sources=len(portable), original_producers=len(originals))


def fingerprint(cache):
    digest = hashlib.sha256()
    files = []
    for directory, suffix in (("in", "*.in"), ("variants", "*.variant"), ("graphics-recipes", "*.recipe")):
        files.extend((cache / directory).glob(suffix))
    for path in sorted(files):
        digest.update(str(path.relative_to(cache)).encode() + b"\0")
        digest.update(path.read_bytes())
    return digest.hexdigest()


def clone(source, target):
    subprocess.run(["cp", "-a", "--reflink=auto", str(source), str(target)], check=True)


def processes(parent):
    found, todo = set(), [parent]
    while todo:
        pid = todo.pop()
        if pid in found:
            continue
        found.add(pid)
        try:
            for task in (Path("/proc") / str(pid) / "task").iterdir():
                todo.extend(map(int, (task / "children").read_text().split()))
        except (OSError, ValueError):
            pass
    return found


def resources(parent):
    rss = 0
    for pid in processes(parent):
        try:
            status = (Path("/proc") / str(pid) / "status").read_text()
            match = re.search(r"^VmRSS:\s+(\d+)", status, re.M)
            rss += int(match[1]) if match else 0
        except OSError:
            pass
    available = re.search(r"^MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text(), re.M)
    return rss, int(available[1])


def stop(process):
    pids = processes(process.pid)
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pid in sorted(pids, reverse=True):
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                pass
        try:
            process.wait(timeout=0.75)
            break
        except subprocess.TimeoutExpired:
            pass


def run_case(binary, translator, capture, case, workers):
    env = dict(os.environ, MESA_SHADER_CACHE_DIR=str(case / "mesa"), MESA_SHADER_CACHE_DISABLE="false")
    env.pop("ZELDA_SHADER_CAPTURE_MIGRATION", None)
    for name in ("ZELDA_GPU_OPERATION_PROFILE", "ZELDA_GPU_MEMORY_AUDIT"):
        env.pop(name, None)
    command = [str(binary), str(translator), str(capture), str(case / "vulkan"), str(workers)]
    started, peak, minimum_available = time.monotonic(), 0, None
    psi_before = Path("/proc/pressure/memory").read_text()
    with (case / "stdout.txt").open("w") as out, (case / "stderr.txt").open("w") as err:
        process = subprocess.Popen(command, cwd=ROOT, env=env, stdout=out, stderr=err, start_new_session=True)
        try:
            while True:
                waited, status, usage = os.wait4(process.pid, os.WNOHANG)
                if waited:
                    process.returncode = os.waitstatus_to_exitcode(status)
                    break
                rss, available = resources(process.pid)
                peak = max(peak, rss)
                minimum_available = available if minimum_available is None else min(minimum_available, available)
                if available < 2 * 1024 * 1024:
                    reason = "self-memavailable-guard"
                    failure = dict(workers=workers, status=reason, completed=False,
                                   process_wall_s=time.monotonic() - started,
                                   sampled_tree_peak_rss_kib=peak, mem_available_kib=available,
                                   guard_threshold_kib=2 * 1024 * 1024, self_imposed_abort=True,
                                   memory_psi=Path("/proc/pressure/memory").read_text())
                    (case / "result.json").write_text(json.dumps(failure, indent=2) + "\n")
                    stop(process)
                    return failure
                time.sleep(0.2)
        except TimeoutError:
            failure = dict(workers=workers, status="self-total-budget", completed=False,
                           process_wall_s=time.monotonic() - started,
                           sampled_tree_peak_rss_kib=peak, min_mem_available_kib=minimum_available,
                           self_imposed_abort=True)
            (case / "result.json").write_text(json.dumps(failure, indent=2) + "\n")
            return failure
        finally:
            if process.returncode is None:
                stop(process)
        if process.returncode:
            raise RuntimeError(f"case failed rc={process.returncode}; {case / 'stderr.txt'}")
    (case / "time.txt").write_text(f"user_s={usage.ru_utime}\nsystem_s={usage.ru_stime}\nmax_rss_kib={usage.ru_maxrss}\n")
    result = json.loads((case / "stdout.txt").read_text().splitlines()[-1])
    result.update(status="complete", completed=True, min_mem_available_kib=minimum_available,
                  guard_threshold_kib=2 * 1024 * 1024, memory_psi_before=psi_before,
                  memory_psi_after=Path("/proc/pressure/memory").read_text())
    log = (case / "stderr.txt").read_text()
    native = {}
    for kind, count, elapsed in re.findall(r"vk: (compute|graphics) preparation joined workers=\d+ ready=(\d+) total=\d+ elapsed_ms=(\d+) success=true", log):
        native[kind] = dict(pipelines=int(count), wall_ms=int(elapsed))
    if set(native) != {"compute", "graphics"}:
        raise RuntimeError(f"missing completed native phase: {case}")
    result.update(native=native, native_ms=sum(v["wall_ms"] for v in native.values()), sampled_tree_peak_rss_kib=peak,
                  process_wall_s=time.monotonic() - started,
                  process_resources=(case / "time.txt").read_text(),
                  loaded_vk_bytes=[int(n) for n in re.findall(r"vk.pipeline_cache loaded_bytes=(\d+)", log)])
    (case / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def budget_expired(_signal, _frame):
    raise TimeoutError("whole benchmark wall budget exhausted")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--captures", type=Path, default=ROOT / "build/profile-rust/shader-cache")
    parser.add_argument("--translator", type=Path, default=ROOT / "build/xlate/totk_xlate")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--cache-state", choices=("warm", "cold"), default="warm")
    parser.add_argument("--budget-seconds", type=int, default=60,
                        help="TOTAL wall budget, including build/setup/both cases/cleanup")
    parser.add_argument("--long-budget-approved", action="store_true",
                        help="use only after the user explicitly approves a budget over 60s")
    parser.add_argument("--skip-build", action="store_true")
    parser.add_argument("--warm-seed", type=Path,
                        help="completed real run with vulkan/ and optional mesa/; default uses captured profile Vulkan cache")
    args = parser.parse_args()
    if args.budget_seconds < 5:
        parser.error("total budget must be at least 5 seconds")
    if args.budget_seconds > 60 and not args.long_budget_approved:
        parser.error("ask the user before a budget over 60s, then pass --long-budget-approved")
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    output = (args.output or ROOT / "build/diagnostics" / f"native-pipelines-{stamp}").resolve()
    output.mkdir(parents=True, exist_ok=False)
    results, selection, workload, status = [], None, None, "incomplete"
    started = time.monotonic()
    signal.signal(signal.SIGALRM, budget_expired)
    # One timer for the entire operation. Reserve two seconds for owned-child
    # termination so cancellation does not extend a 60s budget into another run.
    signal.setitimer(signal.ITIMER_REAL, args.budget_seconds - 2)
    try:
        (output / "manifest.json").write_text(json.dumps(dict(
            captures=str(args.captures.resolve()), translator=str(args.translator.resolve()),
            cache_state=args.cache_state, budget_seconds=args.budget_seconds,
            revision=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
            cache_policy="one before/after pair; private caches; identical captured inputs and warm seeds; no user cache cleared",
            guard="self-imposed MemAvailable < 2097152 KiB abort, not proof of OOM or an incapable desktop",
        ), indent=2) + "\n")
        if not args.skip_build:
            with (output / "build.log").open("w") as log:
                process = subprocess.Popen(["cargo", "build", "--release", "--offline", "--locked", "-p", "nvn", "--example", "captured-pipelines"],
                    cwd=ROOT, env=dict(os.environ, CARGO_PROFILE_RELEASE_DEBUG="2"), stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
                try:
                    if process.wait():
                        raise RuntimeError(f"scoped build failed: {output / 'build.log'}")
                finally:
                    if process.returncode is None:
                        stop(process)
        binary = ROOT / "target/release/examples/captured-pipelines"
        capture = output / "captured"
        selection = snapshot(args.captures.resolve(), capture)
        workload = fingerprint(capture)
        expected, after_workload = None, None
        for workers in (1, 8):
            case = output / f"{args.cache_state}-w{workers}"
            case.mkdir()
            private = case / "captured"
            clone(capture, private)
            if fingerprint(private) != workload:
                raise RuntimeError("captured workload copy changed")
            if args.cache_state == "warm":
                if args.warm_seed:
                    for name in ("vulkan", "mesa"):
                        source = args.warm_seed.resolve() / name
                        if source.is_dir():
                            clone(source, case / name)
                else:
                    clone(args.captures.resolve() / "vulkan-pipelines", case / "vulkan")
            result = run_case(binary, args.translator.resolve(), private, case, workers)
            result.update(state=args.cache_state, path=str(case))
            results.append(result)
            print(json.dumps(dict(case=case.name, status=result["status"], native_ms=result.get("native_ms"), identities=result.get("identities"))), flush=True)
            if not result["completed"]:
                status = result["status"]
                break
            identity = (result["compute"], result["graphics"], result["identities"])
            resulting_workload = fingerprint(private)
            if expected is None:
                expected, after_workload = identity, resulting_workload
            elif identity != expected or resulting_workload != after_workload:
                raise RuntimeError(f"retained pipeline IDs/keys or resulting capture facts differ: {case}")
        else:
            status = "complete"
    except TimeoutError:
        status = "self-total-budget"
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        (output / "results.json").write_text(json.dumps(dict(
            status=status, workload_sha256=workload, selection=selection, results=results,
            budget_seconds=args.budget_seconds, total_wall_s=time.monotonic() - started,
            limits="Actual pipeline creation/retained IDs, not rendering/FPS. One pair only. Cold is empty private Vk+Mesa caches; OS page cache is not cleared. Self guards are not kernel OOM evidence.",
        ), indent=2) + "\n")
        print(output)
    if status != "complete":
        raise SystemExit(1)


if __name__ == "__main__":
    main()
