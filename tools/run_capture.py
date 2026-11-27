"""Bounded frame causality controls for the ordinary real-game runner."""
import math


DEFAULT_SECONDS = 60


def arguments(parser):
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
    parser.add_argument("--frame-causal-texture-lead", type=int, metavar="SECONDS",
                        help="with whole-on-trigger: record texture ownership and queue producer receipts for this long before broad causal collection")
    parser.add_argument("--frame-causal-guest", type=int, metavar="THREAD_ID",
                        help="include detailed wait-to-CPU-event edges for one guest thread in the whole capture")
    parser.add_argument("--frame-causal-ordered-material", action="store_true",
                        help="with whole-on-trigger: capture bounded ordered material ownership and readback batch, queue, page and image retirement receipts")


def validate(parser, args):
    whole = args.frame_causal_whole_seconds
    if args.frame_causal_guest is not None and (
            whole is None or not 0 < args.frame_causal_guest < 2**64):
        parser.error("--frame-causal-guest requires a whole capture and a positive u64 thread ID")
    if args.frame_causal_whole_on_trigger and (not args.frame_causal_manual or whole is None):
        parser.error("--frame-causal-whole-on-trigger requires --frame-causal-manual and --frame-causal-whole-seconds")
    lead = args.frame_causal_texture_lead
    if lead is not None and (not args.frame_causal_whole_on_trigger or not 0 < lead < whole):
        parser.error("--frame-causal-texture-lead requires whole-on-trigger and a positive duration shorter than the whole capture")
    if args.frame_causal_ordered_material and (
            not args.frame_causal_whole_on_trigger or lead is not None or
            args.frame_causal_guest is not None):
        parser.error("--frame-causal-ordered-material requires whole-on-trigger without a guest or texture lead focus")
    if whole is not None:
        if args.mode != "performance" or not args.frame_causal_manual or not 1 <= whole <= 120:
            parser.error("--frame-causal-whole-seconds requires performance mode, --frame-causal-manual and 1-120 seconds")
        budget = args.seconds if args.seconds is not None else DEFAULT_SECONDS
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
    env.pop("ZELDA_FRAME_CAUSAL_TEXTURE_LEAD_SECONDS", None)
    if args.frame_causal_whole_seconds is not None:
        env["ZELDA_FRAME_CAUSAL_WHOLE_SECONDS"] = str(args.frame_causal_whole_seconds)
    if args.frame_causal_whole_on_trigger:
        env["ZELDA_FRAME_CAUSAL_WHOLE_ON_TRIGGER"] = "1"
    if args.frame_causal_texture_lead is not None:
        env["ZELDA_FRAME_CAUSAL_TEXTURE_LEAD_SECONDS"] = str(args.frame_causal_texture_lead)
    if args.frame_causal_guest is not None:
        env["ZELDA_FRAME_CAUSAL_GUEST"] = str(args.frame_causal_guest)
    if args.frame_causal_ordered_material:
        env["ZELDA_FRAME_CAUSAL_ORDERED_MATERIAL"] = "1"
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
