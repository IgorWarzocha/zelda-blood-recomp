"""Retain five completed game runs; leave active runs and named captures alone."""
import argparse
import json
from pathlib import Path
import re
import shutil

ROOT = Path(__file__).resolve().parents[1] / "build/diagnostics"
RUN = re.compile(r"\d{8}T\d{6}\.\d{6}Z-(load|performance)")
KEEP = 5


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


def size(path):
    return sum(p.stat().st_size for p in path.rglob("*")
               if not p.is_symlink() and p.is_file())


def prune(root=ROOT, keep=KEEP, apply=True):
    if keep < 1:
        raise ValueError("retain at least one completed run")
    runs = sorted((p for p in root.iterdir() if completed(p)), reverse=True)
    selected = [p for p in runs[keep:] if not (p / ".keep").exists()]
    report = dict(keep_latest=keep, apply=apply, removed=[], errors=[],
                  retained=[p.name for p in runs if p not in selected],
                  boundary="only completed timestamped runs; active runs, named captures and caches untouched")
    for path in selected:
        try:
            count = size(path)
            if apply:
                shutil.rmtree(path)
            report["removed"].append(dict(run=path.name, logical_bytes=count))
        except OSError as error:
            report["errors"].append(dict(run=path.name, error=str(error)))
    total = sum(item["logical_bytes"] for item in report["removed"])
    if report["removed"] or report["errors"]:
        verb = "removed" if apply else "would remove"
        print(f"Artifact retention: {verb} {len(report['removed'])} completed runs "
              f"({total / 1024 ** 3:.2f} GiB logical), errors={len(report['errors'])}", flush=True)
    if apply:
        pending = root / "retention.pending"
        pending.write_text(json.dumps(report, indent=2) + "\n")
        pending.replace(root / "retention.json")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--keep", type=int, default=KEEP)
    parser.add_argument("--apply", action="store_true", help="delete selected runs; otherwise report only")
    args = parser.parse_args()
    if args.keep < 1:
        parser.error("--keep must be positive")
    report = prune(keep=args.keep, apply=args.apply)
    return bool(report["errors"])


if __name__ == "__main__":
    raise SystemExit(main())
