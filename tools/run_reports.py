"""Owner-specific reports delivered by short-lived hc program terminals."""
import argparse
from collections import deque
import json
from pathlib import Path
import re
import subprocess
import sys

SCOPES = {
    "shader": ("ampere-spirv/", "shader/", "original Ampere", "compiler", "native Ampere access", "preparation", "spirv"),
    "nvn": ("nvn/", "native image", "canonical", "heap", "resident", "budget", "native Ampere access", "coherent resource"),
    "vulkan": ("vk/", "vk:", "vk.", "vk ", "VUID", "DeviceFault", "device lost", "pipeline", "readback"),
    "kernel": ("kernel/", "fs/", "rt/", "service", "RomFS", "loading", "guest exception", "panic", "signal"),
    "cpu": ("cpu/", "compiled-guest/", "recomp", "guest exception", "panic", "signal"),
    "audio": ("audio/", "codec/", "audio:", "codec.", "underrun", "movie cadence"),
}


def destination(value):
    role, separator, terminal = value.partition("=")
    if role not in SCOPES or not separator or not re.fullmatch(r"[a-zA-Z0-9_/-]+", terminal):
        raise argparse.ArgumentTypeError("expected scope=terminal; scopes: " + ", ".join(SCOPES))
    return role, terminal


def read_json(path):
    return json.loads(path.read_text()) if path.exists() else {}


def report(out, role, phase):
    lines = [f"{role} / {phase}: {out}"]
    manifest = read_json(out / "run.json")
    if manifest:
        lines.append("Revision: " + manifest.get("revision", "unknown"))
    build = read_json(out / "build-result.json")
    if build:
        lines.append(f"Build exit={build['exit_code']} elapsed={build['elapsed_seconds']:.2f}s")
    elif phase == "build":
        lines.append("Build outcome unavailable; do not infer success.")
    result = read_json(out / "result.json")
    if result:
        lines.append("Run: " + result.get("outcome", "unknown"))
    if phase != "build":
        captures = sorted(out.glob("window-*.json"), key=lambda p: int(p.stem.split("-")[-1]))
        if captures:
            latest = read_json(captures[-1])
            lines.append(f"Latest capture: {captures[-1].name}, elapsed={latest['elapsed']:.1f}s")
            if role in ("nvn", "vulkan"):
                snapshots = [read_json(p).get("memory", {}) for p in captures]
                rss = [int(s.get("process", {}).get("VmRSS", "0 kB").split()[0]) for s in snapshots]
                lines.append(f"Sampled RSS peak={max(rss) / 1048576:.2f}GiB; latest process={latest.get('memory', {}).get('process', {})}")
                for identity, fields in latest.get("memory", {}).get("drm", {}).items():
                    lines.append(f"DRM {identity.strip()}: resident VRAM={fields.get('drm-resident-vram', 'unknown')}; GTT={fields.get('drm-resident-gtt', 'unknown')} (allocation, not utilisation)")
            if role == "vulkan":
                lines.append("Image for inspection: " + str(captures[-1].with_suffix(".png")))
        lines.append("No gameplay/visual acceptance inferred from counters or process exit.")
    needles = tuple(s.lower() for s in SCOPES[role])
    excerpts = deque(maxlen=4)
    critical = deque(maxlen=3)
    milestones = {}
    # Stream bounded lines: incident context may occupy a multi-megabyte line.
    sources = ["build.log"] if phase == "build" else ["game.err", "game.out", "input.log"]
    for name in sources:
        path = out / name
        if not path.exists():
            continue
        with path.open(errors="replace") as source:
            number = 0
            while True:
                raw = source.readline(4096)
                if not raw:
                    break
                number += 1
                prefix = raw
                while raw and not raw.endswith("\n"):
                    raw = source.readline(4096)
                text = prefix.split("\\n", 1)[0].rstrip()
                relevant = any(needle in text.lower() for needle in needles)
                common = any(s in text.lower() for s in ("error:", "error[", "runtime incident saved", "host: graphics:", "finished `release`"))
                entry = f"{name}:{number}: {text[:650]}" + (" [truncated; see raw log]" if len(text) > 650 else "")
                if common:
                    critical.append(entry)
                elif relevant:
                    # Keep preparation and reclaim facts despite thousands of draw logs.
                    category = next((key for key in ("preparation", "heap", "budget", "pipeline_cache", "compiler worker") if key in text.lower()), None)
                    if category:
                        milestones[category] = entry
                    elif "graphics pipeline create" not in text and "graphics pipeline ready" not in text:
                        excerpts.append(entry)
    lines.extend(list(milestones.values())[-5:])
    lines.extend(excerpts)
    lines.extend(critical)
    if not milestones and not excerpts and not critical:
        lines.append("No matching area diagnostics captured; inspect raw logs if this area is implicated.")
    lines.append(f"Full evidence: {out} (report is selective, not a complete diagnosis)")
    return "\n".join(lines) + "\n"


def publish(out, destinations, phase):
    """Called at real runner boundaries, never a polling worker or another build."""
    for role, terminal in destinations:
        command = ["hc", "run", "--bg", "--rm", "--parent", terminal,
                   "--cwd", str(out), sys.executable, str(Path(__file__).resolve()),
                   "--out", str(out), "--scope", role, "--phase", phase]
        delivery = subprocess.run(command, capture_output=True, text=True)
        with (out / "report-delivery.jsonl").open("a") as log:
            log.write(json.dumps(dict(scope=role, parent=terminal, phase=phase,
                                      exit_code=delivery.returncode, stdout=delivery.stdout,
                                      stderr=delivery.stderr)) + "\n")
        if delivery.returncode:
            print(f"Report delivery failed: {role} -> {terminal}: {delivery.stderr or delivery.stdout}", file=sys.stderr, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--scope", choices=SCOPES, required=True)
    parser.add_argument("--phase", choices=("build", "checkpoint", "exit"), required=True)
    args = parser.parse_args()
    text = report(args.out, args.scope, args.phase)
    path = args.out / f"report-{args.phase}-{args.scope}.txt"
    path.write_text(text)
    print(text, end="", flush=True)


if __name__ == "__main__":
    main()
