#!/usr/bin/env python3
"""Observe one owned game PID for 1-30 seconds without consuming its causal trigger."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import time

sys.dont_write_bytecode = True
import profile_recording
from profile_recording import Recording, export_recordings


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(1024 * 1024):
            value.update(chunk)
    return value.hexdigest()


def stat_fields(path):
    raw = path.read_text()
    name, fields = raw.split("(", 1)[1].rsplit(") ", 1)
    return name, fields.split()


class Target:
    def __init__(self, run, pid, manifest):
        self.run, self.proc = run, Path(f"/proc/{pid}")
        trigger = manifest.get("flags", {}).get("ZELDA_FRAME_CAUSAL_TRIGGER")
        if not trigger or Path(trigger).resolve() != run / "frame-causal-now":
            raise ValueError("manifest does not name this run's exact causal trigger")
        # The live flag keeps the runner's spelling, including a diagnostics symlink.
        self.flag = f"ZELDA_FRAME_CAUSAL_TRIGGER={trigger}".encode()
        executable = manifest["executable"]
        expected = Path(executable["path"]).resolve(strict=True)
        if expected.name != "host" or not os.path.samefile(self.proc / "exe", expected):
            raise ValueError("PID executable does not match the recorded host")
        self.identity = self.snapshot()
        if self.identity["uid"] != os.getuid():
            raise ValueError("PID must belong to the current user, including with --privileged")
        self.check()
        actual_hash = digest(self.proc / "exe")
        if actual_hash != executable["sha256"]:
            raise ValueError("live executable hash does not match the run manifest")
        self.check()
        self.receipt = dict(self.identity, executable=str(expected),
                            executable_sha256=actual_hash, live_trigger=trigger)

    def snapshot(self):
        _, fields = stat_fields(self.proc / "stat")
        executable = (self.proc / "exe").stat()
        return dict(uid=self.proc.stat().st_uid, starttime_ticks=fields[19],
                    executable_device=executable.st_dev, executable_inode=executable.st_ino)

    def check(self):
        if (self.run / "result.json").exists():
            raise RuntimeError("recorded run has ended")
        if self.snapshot() != self.identity:
            raise RuntimeError("owned PID identity changed")
        if self.flag not in (self.proc / "environ").read_bytes().split(b"\0"):
            raise RuntimeError("PID no longer owns the exact recorded run flag")


def image_receipt(run):
    candidates = []
    for path in run.glob("window-*.json"):
        match = re.fullmatch(r"window-(\d+)\.json", path.name)
        if match:
            candidates.append((int(match[1]), path))
    for _, path in sorted(candidates, reverse=True):
        try:
            raw = path.read_bytes()
            metadata = json.loads(raw)
            if metadata.get("capture_source", {}).get("exit_code") != 0:
                continue
            image = path.with_suffix(".png")
            before = image.stat()
            value = digest(image)
            after = image.stat()
            if (before.st_ino, before.st_size, before.st_mtime_ns) != (
                    after.st_ino, after.st_size, after.st_mtime_ns):
                continue
            return dict(path=image.name, sha256=value, mtime_ns=after.st_mtime_ns,
                        metadata_sha256=hashlib.sha256(raw).hexdigest(),
                        elapsed=metadata.get("elapsed"),
                        capture_finished=metadata["capture_source"].get("finished"))
        except (OSError, ValueError, KeyError, TypeError, AttributeError):
            continue
    return None


def task_snapshot(target):
    started = time.monotonic_ns()
    target.check()
    tasks = {}
    for task in target.proc.joinpath("task").iterdir():
        try:
            name, fields = stat_fields(task / "stat")
            row = dict(comm=name, state=fields[0], utime_ticks=int(fields[11]),
                       stime_ticks=int(fields[12]), starttime_ticks=fields[19])
            row["schedstat"] = (task / "schedstat").read_text().strip()
            row["wchan"] = (task / "wchan").read_text().strip()
            _, after = stat_fields(task / "stat")
            if after[19] != fields[19]:
                tasks[task.name] = dict(error="task identity changed during observation")
                continue
            tasks[task.name] = row
        except (FileNotFoundError, ProcessLookupError):
            continue
        except (OSError, ValueError, IndexError) as error:
            tasks[task.name] = dict(error=str(error))
    # A reused parent PID must not publish a mixed-process row.
    target.check()
    return dict(started_monotonic_ns=started, tasks=tasks,
                finished_monotonic_ns=time.monotonic_ns())


def observe(args, run, manifest, target, output):
    metadata = output / "observation.json"
    evidence = dict(pid=args.pid, run=str(run), revision=manifest["revision"],
                    process=target.receipt, clock="CLOCK_MONOTONIC",
                    clock_ticks_per_second=os.sysconf("SC_CLK_TCK"),
                    duration_seconds=args.seconds, sample_interval_seconds=0.2,
                    cpu_frequency_hz=199, perf_stack_bytes=16384,
                    privileged=args.privileged, normal_performance_eligible=False,
                    timing_acceptance=False, gameplay_verified=False, forest_verified=False,
                    scope="Independent owned-process CPU/task observation; no causal rearm or input",
                    tool_sha256=digest(Path(__file__)),
                    recording_helper_sha256=digest(Path(profile_recording.__file__)),
                    status="starting", recording={}, errors=[])

    def save():
        pending = output / "observation.pending"
        fd = os.open(pending, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as stream:
            json.dump(evidence, stream, indent=2)
            stream.write("\n")
        pending.replace(metadata)

    def failure(stage, error):
        evidence["errors"].append(dict(stage=stage, error=str(error)))
        save()

    evidence["image_before"] = image_receipt(run)
    save()
    recording = Recording(output, "perf",
                          ["-p", str(args.pid), "-e", "cpu-clock:u", "-F", "199",
                           "--call-graph", "dwarf,16384"],
                          evidence["recording"], save, privileged=args.privileged)
    attempted_enable = False
    interrupted = False
    task_end = None
    count = 0
    try:
        try:
            target.check()
            recording.start()
            # Perf starts disabled; recheck identity before it can collect samples.
            target.check()
            attempted_enable = True
            recording.control("enable")
            evidence["profiler_status"] = "enabled"
        except Exception as error:
            evidence["profiler_status"] = "failed"
            failure("perf-start", error)
        evidence["status"] = "observing"
        evidence["start_monotonic_ns"] = time.monotonic_ns()
        save()
        deadline = time.monotonic() + args.seconds
        fd = os.open(output / "task-observations.jsonl",
                     os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as stream:
            while time.monotonic() < deadline:
                before = time.monotonic()
                row = task_snapshot(target)
                if (attempted_enable and recording.process.poll() is not None
                        and "early_exit_monotonic_ns" not in evidence["recording"]):
                    evidence["recording"]["early_exit_monotonic_ns"] = time.monotonic_ns()
                    failure("perf-early-exit", f"recorder exit {recording.process.returncode}")
                stream.write(json.dumps(row) + "\n")
                stream.flush()
                count += 1
                remaining = min(deadline - time.monotonic(),
                                0.2 - (time.monotonic() - before))
                if remaining > 0:
                    time.sleep(remaining)
    except KeyboardInterrupt:
        interrupted = True
        failure("observation", "interrupted by controller")
    except Exception as error:
        failure("observation", error)
    finally:
        task_end = time.monotonic_ns()
        try:
            evidence["image_after"] = image_receipt(run)
            evidence["task_samples"] = count
            evidence["status"] = "finalizing"
            save()
            if attempted_enable and recording.process is not None:
                if recording.process.poll() is None:
                    recording.control("disable")
        except Exception as error:
            failure("perf-finalize", error)
        finally:
            try:
                recording.close()
            except Exception as error:
                failure("perf-close", error)
        recorded = evidence["recording"]
        if not all(key in recorded for key in ("enable_ack_ns", "disable_ack_ns")):
            failure("perf-window", "missing enable or disable acknowledgement")
        if recorded.get("returncode") != 0:
            failure("perf-result", f"recorder exit {recorded.get('returncode')}")
        if recorded.get("ownership_returncode") != 0 or "ownership_error" in recorded:
            failure("perf-ownership", recorded.get("ownership_error", "no owned data file"))
        try:
            if (recording.data.exists() and recording.data.stat().st_size > 0
                    and recorded.get("ownership_returncode") == 0):
                export_recordings([recording])
                for name in ("samples.txt", "ips.txt"):
                    if recorded.get(name + "_returncode") != 0:
                        failure("perf-export", f"{name}: {recorded.get(name + '_error', 'export failed')}")
            else:
                evidence["export_skipped"] = "no nonempty owned perf data"
                failure("perf-data", evidence["export_skipped"])
        except Exception as error:
            failure("perf-export", error)
        evidence["profiler_status"] = (
            "failed" if evidence["errors"] else "recorded; sample validity requires inspection")
        evidence["status"] = "interrupted" if interrupted else (
            "failed" if evidence["errors"] else "complete")
        # Publish end only after the recorder, ownership and exports have finished.
        evidence["end_monotonic_ns"] = task_end
        evidence["finished_monotonic_ns"] = time.monotonic_ns()
        save()
    print(metadata, flush=True)
    return 130 if interrupted else int(bool(evidence["errors"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="exact runner-published artifact directory")
    parser.add_argument("pid", type=int, help="exact live host PID owned by the current user")
    parser.add_argument("label", help="new output label: lowercase letters, digits, '-' or '_'")
    parser.add_argument("--seconds", type=float, default=20, help="observation duration, 1-30 (default: 20)")
    parser.add_argument("--privileged", action="store_true",
                        help="use configured sudo -n for process-scoped perf; change no security settings")
    args = parser.parse_args()
    if args.pid <= 0 or not 1 <= args.seconds <= 30:
        parser.error("PID must be positive and duration must be 1-30 seconds")
    if re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,47}", args.label) is None:
        parser.error("label must be 1-48 safe lowercase characters, starting with a letter or digit")
    try:
        run = args.run.expanduser().resolve(strict=True)
        manifest = json.loads((run / "run.json").read_text())
        target = Target(run, args.pid, manifest)
        output = run / (args.label + "-cpu-private")
        output.mkdir(mode=0o700, exist_ok=False)
    except (OSError, ValueError, KeyError, IndexError, RuntimeError) as error:
        parser.error(str(error))
    return observe(args, run, manifest, target, output)


if __name__ == "__main__":
    raise SystemExit(main())
