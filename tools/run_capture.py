"""Explicit frame capture plans for the ordinary real-game runner."""
from dataclasses import dataclass
from pathlib import Path
import math
import shlex


GLYPH_FRAGMENT = "647bbb74b5ac33ea8444ae17d34c25bf2608be57c91069db1523a684d3c6d52f"
GPU_AUDIT_DEFAULT_RECORDS = 8192
GPU_AUDIT_MAX_RECORDS = 65536


def arguments(parser):
    parser.add_argument("--gpu-audit-manual", action="store_true",
                        help="arm a private manually triggered metadata audit; sampled-input sweep disabled, diagnostic resource paths, not timing acceptance")
    parser.add_argument("--gpu-audit-records", type=int, metavar="N",
                        help=f"with --gpu-audit-manual: record budget (1-{GPU_AUDIT_MAX_RECORDS}; default: {GPU_AUDIT_DEFAULT_RECORDS})")
    causal = parser.add_mutually_exclusive_group()
    causal.add_argument("--frame-causal-movie", action="store_true",
                        help="capture eight causal frames 10s after first guest present, without menu input; private diagnostic, bounded to 2s")
    causal.add_argument("--frame-causal-on-input", nargs="?", const=1.0, type=float,
                        metavar="SECONDS", help="load mode: capture eight causal frames after first A input plus this delay (default 1s); bounded to 2s")
    causal.add_argument("--frame-causal-manual", action="store_true",
                        help="arm causal capture only when the printed fresh trigger is created; supports acknowledged perf attachment")
    parser.add_argument("--frame-causal-whole-seconds", type=int, metavar="SECONDS",
                        help="with --frame-causal-manual: lightweight queue/frame overview (1-120s); starts at first present unless --frame-causal-whole-on-trigger")
    parser.add_argument("--frame-causal-whole-on-trigger", action="store_true",
                        help="with --frame-causal-manual and --frame-causal-whole-seconds: start overview at the first fault-checked guest present after the manual marker")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--frame-trigger-on-video", action="store_true",
                       help="retain frame capture settings and trigger after nonblank movie delivery")
    group.add_argument("--frame-trigger-manual", action="store_true",
                       help="retain frame capture settings without automatically creating the trigger")
    group.add_argument("--capture-glyph", action="store_true",
                       help="prepare one manually triggered glyph operation capture with its actual first matching target")


def validate(parser, args):
    if args.gpu_audit_records is not None:
        if not args.gpu_audit_manual:
            parser.error("--gpu-audit-records requires --gpu-audit-manual")
        if not 1 <= args.gpu_audit_records <= GPU_AUDIT_MAX_RECORDS:
            parser.error(f"--gpu-audit-records must be between 1 and {GPU_AUDIT_MAX_RECORDS}")
    whole = args.frame_causal_whole_seconds
    if args.frame_causal_whole_on_trigger and (not args.frame_causal_manual or whole is None):
        parser.error("--frame-causal-whole-on-trigger requires --frame-causal-manual and --frame-causal-whole-seconds")
    if whole is not None:
        if args.mode != "performance" or not args.frame_causal_manual or not 1 <= whole <= 120:
            parser.error("--frame-causal-whole-seconds requires performance mode, --frame-causal-manual and 1-120 seconds")
        budget = args.seconds if args.seconds is not None else (60 if args.mode == "performance" else 180)
        if budget < whole + 2:
            parser.error("--seconds must be at least --frame-causal-whole-seconds + 2 for actual GPU-result draining")
    delay = args.frame_causal_on_input
    if delay is not None and (args.mode != "load" or not math.isfinite(delay) or not 0 <= delay <= 60):
        parser.error("--frame-causal-on-input requires load mode and a finite delay from 0 to 60 seconds")


def causal_environment(args, env, out):
    env.pop("ZELDA_FRAME_CAUSAL_TRACE", None)
    env.pop("ZELDA_FRAME_CAUSAL_TRIGGER", None)
    env.pop("ZELDA_FRAME_CAUSAL_WHOLE_SECONDS", None)
    env.pop("ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER", None)
    if args.frame_causal_whole_seconds is not None:
        env["ZELDA_FRAME_CAUSAL_WHOLE_SECONDS"] = str(args.frame_causal_whole_seconds)
    if args.frame_causal_whole_on_trigger:
        env["ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER"] = "1"
    if args.frame_causal_movie:
        env["ZELDA_FRAME_CAUSAL_TRACE"] = str(out / "frame-causal.tsv")
        return None
    if args.frame_causal_on_input is None and not args.frame_causal_manual:
        return None
    trigger = out / "frame-causal-now"
    env.update(ZELDA_FRAME_CAUSAL_TRACE=str(out / "frame-causal.tsv"),
               ZELDA_FRAME_CAUSAL_TRIGGER=str(trigger))
    if args.frame_causal_manual:
        if args.frame_causal_whole_on_trigger:
            print(f"Manual causal trigger: {trigger}; whole overview starts at the next fault-checked guest present after this marker", flush=True)
            print(f"Collect {args.frame_causal_whole_seconds}s plus the existing bounded GPU-result tail; the run deadline is unchanged and preexisting job edges remain missing.", flush=True)
        else:
            print(f"Manual causal trigger: {trigger}; do not create before profiler attachment acknowledgement", flush=True)
        return None
    return trigger


def audit_environment(args, env, out):
    if not args.gpu_audit_manual:
        return None
    records = args.gpu_audit_records if args.gpu_audit_records is not None else GPU_AUDIT_DEFAULT_RECORDS
    path, trigger = out / "gpu-audit.txt", out / "gpu-audit-now"
    if any(p.exists() or p.is_symlink() for p in (path, trigger)):
        raise ValueError("manual GPU audit requires fresh run-local output and trigger paths")
    settings = dict(ZELDA_GPU_AUDIT_PATH=str(path),
                    ZELDA_GPU_AUDIT_TRIGGER=str(trigger),
                    ZELDA_GPU_AUDIT_MAX_RECORDS=str(records),
                    ZELDA_GPU_AUDIT_AFTER_MS="0",
                    ZELDA_GPU_AUDIT_READ_IMAGES="0")
    # environment() removed inherited audits. Only this bounded metadata policy
    # is restored; WORLD_KEYS and the explicit sampled-input sweep stay disabled.
    env.update(settings)
    print(f"Manual GPU metadata audit trigger: {trigger}", flush=True)
    print("At the intended scene: touch -- " + shlex.quote(str(trigger)), flush=True)
    print(f"GPU audit output: {path}; max_records={records}; first-seen pipeline/view facts, not a complete pass history or timing acceptance",
          flush=True)
    print("Active audit changes image sharing, visibility preflight, clear materialization and readback routing; READ_IMAGES=0 disables only the sampled-input sweep.",
          flush=True)
    return dict(mode="manual_metadata", path=str(path), trigger=str(trigger),
                settings=settings, max_records=records, read_images=False,
                world_boundary=False, timing_acceptance=False,
                trigger_created=False, visibility_verified=False)


@dataclass(frozen=True)
class Plan:
    settings: dict
    trigger: Path
    path: Path
    on_video: bool
    preset: str | None

    def inherited(self, inherited):
        result = {key: value for key, value in inherited.items()
                  if not key.startswith("ZELDA_FRAME_DUMP_")}
        result.update(self.settings)
        return result

    def metadata(self):
        return dict(preset=self.preset, trigger=str(self.trigger), path=str(self.path),
                    trigger_mode="video" if self.on_video else "manual",
                    settings=self.settings, visibility_verified=False,
                    timing_acceptance=False)

    def announce(self):
        if not self.on_video:
            print("At the intended scene, arm capture from another terminal:", flush=True)
            print("touch -- " + shlex.quote(str(self.trigger)), flush=True)
        print(f"Frame capture prefix: {self.path}; diagnostic run, not timing acceptance", flush=True)


def prepare(args, inherited, root, out):
    if not (args.frame_trigger_on_video or args.frame_trigger_manual or args.capture_glyph):
        return None
    if args.capture_glyph:
        settings = dict(ZELDA_FRAME_DUMP_AT="1", ZELDA_FRAME_DUMP_STAGE="operation",
                        ZELDA_FRAME_DUMP_INPUTS="1", ZELDA_FRAME_DUMP_COUNT="1",
                        ZELDA_FRAME_DUMP_PRODUCER=GLYPH_FRAGMENT,
                        ZELDA_FRAME_DUMP_TARGET="first-operation",
                        ZELDA_FRAME_DUMP_TRIGGER=str(out / "capture-now"),
                        ZELDA_FRAME_DUMP_PATH=str(out / "glyph"))
    else:
        settings = {key: value for key, value in inherited.items()
                    if key.startswith("ZELDA_FRAME_DUMP_")}
    trigger = settings.get("ZELDA_FRAME_DUMP_TRIGGER")
    if not trigger:
        raise ValueError("explicit frame capture requires ZELDA_FRAME_DUMP_TRIGGER")
    if not settings.get("ZELDA_FRAME_DUMP_AT"):
        raise ValueError("explicit frame capture requires ZELDA_FRAME_DUMP_AT")
    trigger = Path(trigger)
    if not trigger.is_absolute():
        trigger = root / trigger
    if trigger.exists():
        raise ValueError("frame trigger must be a fresh nonexistent path")
    path = Path(settings.get("ZELDA_FRAME_DUMP_PATH", "build/diagnostics/guest-frame.rgba"))
    if not path.is_absolute():
        path = root / path
    settings.update(ZELDA_FRAME_DUMP_TRIGGER=str(trigger), ZELDA_FRAME_DUMP_PATH=str(path))
    return Plan(settings, trigger, path, args.frame_trigger_on_video,
                "glyph-first-operation" if args.capture_glyph else None)
