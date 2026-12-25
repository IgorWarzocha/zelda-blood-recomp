#!/usr/bin/env python3
"""zelda: play the game, benchmark Forest, and read the results.

  zelda                         play on the current workspace (no logging, zero overhead)
  zelda play [run-game flags]   same, with options such as --log, --build, --visible-gamescope
      --blood                   the Blood host instead of the Rust one
  zelda bench [options]         uncapped Forest throughput on the private display, then verdict
      --blood                   measure the Blood host; it has no frame trace, only CPU samples
      --paced                   honour the game's present interval as in normal play
      --static                  no 360-degree camera pan
      --no-build                reuse target/release/host instead of rebuilding
      --guest-detail            also trace per-SVC guest scheduler events (fewer frames fit)
      --queue-detail            link sealed lists, queue waits and submissions to GPU batches
      --switch-events           record per-thread context switches beside CPU samples
      -- FLAGS...               anything else goes to tools/run-game.py
  zelda verdict [RUN]           headline numbers; also saved as RUN/summary.{txt,json}
  zelda compare [BASE] [CAND]   CAND (default latest) against BASE (default pinned baseline)
  zelda pin [RUN]               make RUN the baseline (kept by retention; replaces the previous pin)
  zelda frames [RUN] [--all]    per-frame breakdown of the traced window
  zelda sql [RUN] [QUERY]       SQL over the trace and CPU samples (no QUERY prints the tables)
  zelda look [RUN] [--vs RUN|none]  screenshot contact sheet vs baseline and Switch 2 references
  zelda runs                    recent benchmark runs

RUN is a directory, a unique name prefix, `latest` (default) or `baseline`.
Every report starts with a RESULT line. Exit codes: 0 OK, 3 DEGRADED (usable, read the
WARNING lines), 1 FAILED (run or measurement broken), 2 NOT COMPARABLE (compare only).
Agents launch `zelda bench` through Herdr: `hc run --bg -- zelda bench`.
"""
import os
from pathlib import Path
import sys

TOOLS = Path(__file__).resolve().parent
sys.path.insert(0, str(TOOLS))

import zelda_report as report  # noqa: E402


def run_tool(script, args):
    os.execv(sys.executable, [sys.executable, str(TOOLS / script), *args])


def bench(args):
    profile, runner = ["--forest"], []
    if "--" in args:
        split = args.index("--")
        args, runner = args[:split], args[split + 1:]
    if "--paced" in args:
        args.remove("--paced")
        os.environ.pop("ZELDA_UNCAPPED_PRESENT", None)
    else:
        os.environ["ZELDA_UNCAPPED_PRESENT"] = "1"
    for arg in args:
        if arg == "--blood":
            runner.append("--blood")
            profile.append("--no-causal-trigger")
        elif arg == "--static":
            runner.append("--static")
        elif arg == "--no-build":
            runner.append("--no-build")
        elif arg == "--guest-detail":
            runner.append("--frame-causal-guest-detail")
        elif arg == "--queue-detail":
            runner.append("--frame-causal-queue-detail")
        elif arg == "--switch-events":
            profile.append("--perf-switch-events")
        else:
            raise SystemExit(f"zelda bench: unknown option {arg} (runner flags go after --)")
    run_tool("profile_causal.py", [*profile, "--", *runner])


def positional(args, count):
    values = [a for a in args if not a.startswith("--")]
    return values + [None] * (count - len(values))


def main(argv):
    command, args = (argv[0], argv[1:]) if argv else ("play", [])
    if command.startswith("--"):
        command, args = "play", argv
    if command in ("-h", "help"):
        print(__doc__)
        return 0
    if command == "play":
        run_tool("run-game.py", ["play", *args])
    if command == "bench":
        bench(args)
    if command == "verdict":
        run = report.resolve(positional(args, 1)[0])
        summary = report.summarize(run)
        print(report.write(run, summary))
        return report.exit_code(summary)
    if command == "compare":
        first, second = positional(args, 2)
        base = report.resolve(first if second else None, default="baseline")
        cand = report.resolve(second if second else first)
        text, ok = report.compare_text(report.summarize(base), report.summarize(cand), force="--force" in args)
        print(text)
        return 0 if ok else 2
    if command == "pin":
        run = report.resolve(positional(args, 1)[0])
        previous = report.pin(run)
        print(f"baseline: {run.name}" + (f" (unpinned {previous.name})" if previous and previous != run else ""))
        return 0
    if command == "frames":
        import zelda_trace
        run = report.resolve(positional(args, 1)[0])
        trace = zelda_trace.load(run)
        if trace is None:
            raise SystemExit(f"{run.name} has no frame-causal.tsv")
        for problem in trace.problems():
            print("WARNING  " + problem)
        rows = zelda_trace.frames(trace)
        summary = zelda_trace.frame_summary(rows)
        print(" ".join(f"{k}={v:.2f}" if isinstance(v, float) else f"{k}={v}" for k, v in summary.items() if k != "waits_ms_f"))
        shown = rows if "--all" in args else sorted(rows, key=lambda r: -r["ms"])[:15]
        print(f"{'frame':>5} {'ms':>6} {'gpu':>6} {'batch':>5} {'draws':>6}  top waits (ms by kind@thread role; idle guest workers omitted)")
        for r in sorted(shown, key=lambda r: r["index"]):
            waits = ", ".join([f"{k} {v:.1f}" for k, v in r["waits"].items()
                               if not zelda_trace.idle_worker_wait(k)][:5])
            print(f"{r['index']:5d} {r['ms']:6.1f} {report.fmt(r['gpu_busy_ms'], '6.1f'):>6} {r['batches']:5d} {r['draws']:6d}  {waits}")
        return 0
    if command == "sql":
        import sqlite3
        import zelda_trace
        values = [a for a in args if not a.startswith("--")]
        run, query = None, None
        if values and (Path(values[0]).is_dir() or values[0] in ("latest", "baseline")
                       or any(p.name.startswith(values[0]) for p in report.runs(None))):
            run, values = values[0], values[1:]
        query = " ".join(values) if values else None
        run = report.resolve(run)
        if query is None:
            print(f"{run.name}\n{zelda_trace.TABLES}")
            return 0
        trace = zelda_trace.load(run)
        names = report.thread_names(run, trace)
        db = zelda_trace.database(run, trace, names)
        try:
            cursor = db.execute(query)
        except sqlite3.OperationalError as exc:
            # Switch exports can exceed a million rows. Load only on demand.
            if str(exc).lower() not in ("no such table: cpu_slices", "no such table: main.cpu_slices"):
                raise
            sync = report.read_json(run / "cpu-profile-private/synchronization.json") or {}
            if sync.get("recordings", {}).get("perf", {}).get("switches.txt_returncode") != 0:
                raise SystemExit("cpu_slices requires a completed zelda bench --switch-events export")
            try:
                zelda_trace.add_cpu_slices(db, run)
            except (OSError, ValueError) as error:
                raise SystemExit(f"cpu_slices unavailable: {error}") from error
            cursor = db.execute(query)
        print("\t".join(d[0] for d in cursor.description or []))
        for count, row in enumerate(cursor):
            if count == 500:
                print("... truncated at 500 rows; add LIMIT/aggregation")
                break
            print("\t".join(str(v) for v in row))
        return 0
    if command == "look":
        import zelda_look
        run = report.resolve(positional(args, 1)[0])
        vs = args[args.index("--vs") + 1] if "--vs" in args else "baseline"
        base = None if vs == "none" else (report.baseline() if vs == "baseline" else report.resolve(vs))
        path, lines = zelda_look.sheet(run, base if base != run else None)
        print("\n".join(lines))
        print(f"sheet: {path}")
        return 0
    if command == "runs":
        pinned = report.baseline()
        for run in report.runs()[-8:]:
            summary = report.read_json(run / "summary.json") or {}
            fps = (summary.get("fps") or {}).get("mean")
            mark = "  <- baseline" if run == pinned else ""
            print(f"{run.name}  {report.fmt(fps, '6.2f', '     ?')} fps{mark}")
        return 0
    raise SystemExit(f"unknown command: {command}\n{__doc__}")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
