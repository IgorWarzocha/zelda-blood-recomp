"""One bounded-memory scan of the exact run's existing profiling evidence."""
from collections import Counter
from functools import lru_cache
import re


def records(path):
    if not path.exists():
        return
    with path.open(errors="replace") as stream:
        number = 0
        while True:
            part = stream.readline(8192)
            if not part:
                break
            number += 1
            prefix = part.rstrip()
            while part and not part.endswith("\n"):
                part = stream.readline(8192)
            yield number, prefix


def fields(text):
    return dict(re.findall(r"([\w-]+)=([^\s;]+)", text))


def workload(out):
    path = out / "game.err"
    stamp = path.stat() if path.exists() else None
    return _scan(path, (stamp.st_size, stamp.st_mtime_ns) if stamp else None)


@lru_cache(maxsize=1)
def _scan(path, stamp):
    data = dict(identities={}, gpu={}, unavailable=0, admissions={}, proofs={},
                replay={}, cpu={}, cpu_total=None, progress=None, images={})
    for number, text in records(path):
        if text.startswith("nvn: prepared native compute installed "):
            row = fields(text)
            data["identities"][row["program"]] = row
        elif text.startswith("vk.operation_profile sample="):
            match = re.search(r"sample=\d+ (.*?) gpu_ns=(\d+)", text)
            if not match:
                data["unavailable"] += 1
                continue
            label, duration = match.groups()
            sample = data["gpu"].setdefault(label, dict(fields(label), count=0,
                total_ns=0, min_ns=int(duration), max_ns=0, line=number))
            value = int(duration)
            sample.update(count=sample["count"] + 1,
                          total_ns=sample["total_ns"] + value,
                          min_ns=min(sample["min_ns"], value),
                          max_ns=max(sample["max_ns"], value), line=number)
        elif text.startswith(("nvn.buffer_admission ", "nvn.root_proofs")):
            row = fields(text)
            kind = "admissions" if text.startswith("nvn.buffer") else "proofs"
            # Runtime emits at most 16 retained sources plus current observations.
            key = (row.get("source"), text.split()[0])
            target = data[kind]
            target.pop(key, None)
            target[key] = dict(line=number, **row)
            if len(target) > 64:
                del target[next(iter(target))]
        elif text.startswith("nvn.replay_cpu summary="):
            row = fields(text)
            entry = data["replay"].setdefault(row["kind"], dict(
                windows=0, calls=0, wall_us=0, first_ms=int(row["first_elapsed_ms"]),
                last_ms=0, phases=Counter(), line=number))
            entry.update(windows=entry["windows"] + 1,
                         calls=entry["calls"] + int(row["calls"]),
                         wall_us=entry["wall_us"] + int(row["total_wall_us"]),
                         last_ms=int(row["last_elapsed_ms"]), line=number)
            entry["phases"].update({key: int(value) for key, value in
                re.findall(r"([\w-]+):(\d+)", row.get("phases_wall_us", ""))})
        elif text.startswith("cpu-costs:"):
            data["cpu_total"] = dict(line=number, **fields(text))
        elif text.startswith("cpu-cost-kind:"):
            row = fields(text)
            data["cpu"][row["kind"]] = dict(line=number, **row)
        elif text.startswith("nvn.replay_progress "):
            data["progress"] = f"game.err:{number}: {text[:700]}"
        elif "persistent exact image owner reuse=" in text:
            data["images"]["reuse"] = f"game.err:{number}: {text[:650]}"
        elif "native texture LRU evictions=" in text:
            data["images"]["residency"] = f"game.err:{number}: {text[:650]}"
    return data


def gpu_lines(out):
    data = workload(out)
    samples = data["gpu"]
    if not samples:
        return ["GPU source timings unavailable; do not infer fast or idle GPU."]
    lines = [f"GPU samples={sum(row['count'] for row in samples.values())} "
             f"unavailable={data['unavailable']}; sparse ALL_COMMANDS intervals, "
             "not total GPU busy time or isolated shader cost"]
    for label, row in sorted(samples.items(), key=lambda pair:
            pair[1]["total_ns"] / pair[1]["count"], reverse=True)[:4]:
        identity = data["identities"].get(row.get("program"), {})
        lines.append(f"game.err:{row['line']}: {label} n={row['count']} "
                     f"mean_ms={row['total_ns'] / row['count'] / 1e6:.4f} "
                     f"min_ms={row['min_ns'] / 1e6:.4f} max_ms={row['max_ns'] / 1e6:.4f} "
                     f"source={identity.get('source', 'unknown')} "
                     f"fingerprint={identity.get('fingerprint', 'unknown')}")
    return lines


def replay_lines(out):
    data = workload(out)
    lines = []
    for kind, row in sorted(data["replay"].items(),
                            key=lambda pair: pair[1]["wall_us"], reverse=True)[:4]:
        phases = ",".join(f"{name}:{value / 1e6:.3f}s"
                          for name, value in row["phases"].most_common(3))
        lines.append(f"game.err:{row['line']}: {kind} windows={row['windows']} "
                     f"interval_ms={row['first_ms']}..{row['last_ms']} calls={row['calls']} "
                     f"wall_s={row['wall_us'] / 1e6:.3f} phases={phases}; "
                     "nested/concurrent/wait-inclusive, not additive CPU busy time")
    if data["progress"]:
        lines.append(data["progress"])
    return lines or ["Replay timing evidence unavailable."]
