"""Keep raw data for five completed game runs, plus explicitly justified baselines."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1] / "build/diagnostics"
RUN = re.compile(r"\d{8}T\d{6}\.\d{6}Z-(load|performance)")
KEEP = 5
MAX_AGE_HOURS = 48
INCOMPLETE_GRACE_SECONDS = 3600
PROTECTED = {".elf-cache", "retention.json", "retention.pending"}


def completed(path):
    if path.is_symlink() or not path.is_dir() or not RUN.fullmatch(path.name):
        return False
    try:
        manifest = json.loads((path / "run.json").read_text())
        result = json.loads((path / "result.json").read_text())
    except (OSError, ValueError):
        return False
    return (isinstance(manifest, dict) and isinstance(result, dict) and
            manifest.get("mode") == RUN.fullmatch(path.name)[1] and
            (isinstance(result.get("status"), str) or
             isinstance(result.get("outcome"), str) and
             type(result.get("runner_exit")) is int))


def pinned(path):
    marker = path / ".keep"
    if marker.is_symlink() or not marker.is_file():
        return False
    with marker.open("rb") as stream:
        return bool(stream.read(1024).strip())


def prune(root=ROOT, keep=KEEP, apply=True, *, active=None, max_age_hours=MAX_AGE_HOURS):
    if keep < 1:
        raise ValueError("retain at least one completed run")
    if not root.is_dir():
        return dict(keep_latest=keep, apply=apply, eligible=0, pinned_older=0, errors=[])
    now = time.time()
    max_age_seconds = max_age_hours * 3600
    active_name = Path(active).name if active is not None else None
    completed_runs = []
    selected = []
    pinned_older = 0
    for entry in sorted(root.iterdir()):
        name = entry.name
        if name in PROTECTED or entry.is_symlink() or not entry.is_dir():
            continue
        if completed(entry):
            completed_runs.append(entry)
            continue
        if name == active_name:
            continue
        if pinned(entry):
            pinned_older += 1
            continue
        age = now - entry.stat().st_mtime
        if RUN.fullmatch(name):
            # Incomplete/killed timestamped run: keep a grace window so an
            # overlapping earlier launch is never pruned mid-run.
            if age > INCOMPLETE_GRACE_SECONDS and (active_name is None or name < active_name):
                selected.append(name)
        elif name.endswith("-build"):
            if age > INCOMPLETE_GRACE_SECONDS:
                selected.append(name)
        elif not name.startswith(".") and age > max_age_seconds:
            selected.append(name)

    completed_runs.sort(reverse=True)
    for older in completed_runs[keep:]:
        if older.name == active_name:
            continue
        if pinned(older):
            pinned_older += 1
        else:
            selected.append(older.name)

    selected = sorted(set(selected))
    report = dict(keep_latest=keep, max_age_hours=max_age_hours, apply=apply,
                  eligible=len(selected), pinned_older=pinned_older, errors=[])
    if selected:
        # Preserve indexed summaries, even if the rest of their run is ignored.
        # Restrict cleanup to the diagnosed paths, never the build or profile roots.
        clean = subprocess.run(["git", "clean", "-fdXq" if apply else "-ndX", "--", *selected],
                               cwd=root, stdout=subprocess.DEVNULL if apply else None,
                               stderr=subprocess.PIPE, text=True)
        if clean.returncode:
            report["errors"].append(clean.stderr.strip() or f"git clean exited {clean.returncode}")
            print(f"Artifact retention failed: {report['errors'][0]}", flush=True)
    if apply:
        pending = root / "retention.pending"
        pending.write_text(json.dumps(report, indent=2) + "\n")
        pending.replace(root / "retention.json")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--keep", type=int, default=KEEP)
    parser.add_argument("--max-age-hours", type=float, default=MAX_AGE_HOURS,
                        help=f"prune unpinned named dirs older than this (default: {MAX_AGE_HOURS}h)")
    parser.add_argument("--apply", action="store_true", help="delete selected runs; otherwise report only")
    args = parser.parse_args()
    if args.keep < 1:
        parser.error("--keep must be positive")
    if args.max_age_hours < 0:
        parser.error("--max-age-hours must be nonnegative")
    report = prune(keep=args.keep, apply=args.apply, max_age_hours=args.max_age_hours)
    return bool(report["errors"])


if __name__ == "__main__":
    raise SystemExit(main())
