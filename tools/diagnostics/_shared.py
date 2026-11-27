"""Bounded readers for captured run evidence; no live GPU or process operations."""
from collections import deque
import json


def read_json(path):
    return json.loads(path.read_text()) if path.exists() else {}


def captures(out):
    return sorted(out.glob("window-*.json"), key=lambda p: int(p.stem.split("-")[-1]))


def memory(out):
    paths = captures(out)
    if not paths:
        return []
    snapshots = [read_json(p).get("memory", {}) for p in paths]
    latest = snapshots[-1]
    rss = [int(s.get("process", {}).get("VmRSS", "0 kB").split()[0]) for s in snapshots]
    lines = [f"Sampled RSS peak={max(rss) / 1048576:.2f}GiB; latest process={latest.get('process', {})}"]
    for identity, fields in latest.get("drm", {}).items():
        lines.append(f"DRM {identity.strip()}: resident VRAM={fields.get('drm-resident-vram', 'unknown')}; GTT={fields.get('drm-resident-gtt', 'unknown')} (allocation, not utilisation)")
    return lines


def logs(out, phase, patterns, milestones=()):
    needles = tuple(s.lower() for s in patterns)
    excerpts, critical, saved = deque(maxlen=4), deque(maxlen=3), {}
    sources = (["build.log"] if phase == "build" else
               ["game.err", "game.out", "display.err", "display.out", "input.log"])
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
                # One incident context can be a multi-megabyte physical line.
                while raw and not raw.endswith("\n"):
                    raw = source.readline(4096)
                text = prefix.split("\\n", 1)[0].rstrip()
                lower = text.lower()
                common = any(s in lower for s in ("error:", "error[", "runtime incident saved", "host: graphics:", "finished `release`"))
                entry = f"{name}:{number}: {text[:650]}" + (" [truncated; see raw log]" if len(text) > 650 else "")
                if common:
                    critical.append(entry)
                elif any(needle in lower for needle in needles):
                    category = next((key for key in milestones if key in lower), None)
                    if category:
                        saved[category] = entry
                    elif "graphics pipeline create" not in text and "graphics pipeline ready" not in text:
                        excerpts.append(entry)
    return list(saved.values())[-5:] + list(excerpts) + list(critical)
