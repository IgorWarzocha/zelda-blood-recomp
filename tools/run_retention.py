"""Keep raw data for five completed game runs, plus explicitly justified baselines."""
import argparse
import json
from pathlib import Path
import re
import subprocess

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


def pinned(path):
    marker = path / ".keep"
    if marker.is_symlink() or not marker.is_file():
        return False
    with marker.open("rb") as stream:
        return bool(stream.read(1024).strip())


def prune(root=ROOT, keep=KEEP, apply=True):
    if keep < 1:
        raise ValueError("retain at least one completed run")
    runs = sorted((p for p in root.iterdir() if completed(p)), reverse=True)
    selected = [p.name for p in runs[keep:] if not pinned(p)]
    report = dict(keep_latest=keep, apply=apply, eligible=len(selected),
                  pinned_older=len(runs[keep:]) - len(selected), errors=[])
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
    parser.add_argument("--apply", action="store_true", help="delete selected runs; otherwise report only")
    args = parser.parse_args()
    if args.keep < 1:
        parser.error("--keep must be positive")
    report = prune(keep=args.keep, apply=args.apply)
    return bool(report["errors"])


if __name__ == "__main__":
    raise SystemExit(main())
