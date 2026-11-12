"""NVN owner: residency, reclamation, resource ownership and native access."""
from collections import Counter, deque
import re

from ._shared import logs, memory


def _evidence(out):
    path = out / "game.err"
    if not path.exists():
        return []
    heap_attempts = heap_bytes = 0
    heap_line = budget_line = ledger_line = None
    budget_changes = 0
    minimum_budget = latest_budget = None
    candidates = deque(maxlen=2)
    first_candidates = []
    last_sequence = None
    ledger_status = None
    fault_header = None
    source_counters = {}
    phase_totals = {}
    # Incident contexts are escaped multi-megabyte physical lines. Scan bounded
    # chunks without loading/dumping that line or losing its nested source IDs.
    with path.open(errors="replace") as source:
        number = 0
        while True:
            raw = source.readline(4096)
            if not raw:
                break
            number += 1
            prefix = raw
            carry = ""
            while raw:
                chunk = carry + raw
                if "immutable_pending_source_ledger" in chunk and ledger_line != number:
                    ledger_line = number
                    candidates.clear()
                    first_candidates.clear()
                    last_sequence = ledger_status = None
                for found in re.finditer(r"sequence=(\d+) PendingStage \{ stage: (\w+), source: ([0-9a-f]{64})", chunk):
                    item = (int(found[1]), found[2], found[3])
                    if item[0] == last_sequence:
                        continue
                    last_sequence = item[0]
                    if len(first_candidates) < 2:
                        first_candidates.append(item)
                    candidates.append(item)
                status = re.search(r"ledger_pending_entries=(\d+) text_truncated=(true|false)", chunk)
                if status:
                    ledger_status = status.groups()
                header = re.search(r"(?:native Ampere fault verdict allocation cookie mismatch|executed native Ampere access has no coherent resource|executed native sampler wrap requires filter/offset lowering): stage=\w+ source=[0-9a-f]{64}(?: misses=\d+ sampler_id=0x[0-9a-f]+ raw_wrap=\[[0-7, ]+\])?", chunk)
                if header:
                    fault_header = (number, header[0])
                if raw.endswith("\n"):
                    break
                carry = chunk[-256:]
                raw = source.readline(4096)
            if "phase=resident-free-page-growth" in prefix:
                sample = re.search(r"rss_before=Some\((\d+)\).*rss_after=Some\((\d+)\)", prefix)
                if sample:
                    heap_attempts += 1
                    heap_bytes += max(0, int(sample[1]) - int(sample[2]))
                    heap_line = number
            if "texture residency budget adjusted" in prefix:
                target = re.search(r"current=(\d+)", prefix)
                if target:
                    latest_budget = int(target[1])
                    minimum_budget = latest_budget if minimum_budget is None else min(minimum_budget, latest_budget)
                    budget_changes += 1
                    budget_line = number
            for counter in ("immutable texture captures", "texture source upload_checks", "dependency-keyed image/sampler plans", "typed-stage device-image consumers", "canonical buffer page batches"):
                if counter in prefix:
                    source_counters[counter] = (number, prefix.strip()[:1024])
            if prefix.startswith("nvn.replay_cpu summary="):
                summary = re.search(r"kind=(\S+) calls=(\d+) total_wall_us=(\d+) first_elapsed_ms=(\d+) last_elapsed_ms=(\d+).*phases_wall_us=(.*?) nested", prefix)
                if summary:
                    kind, calls, total, first, last, phases = summary.groups()
                    item = phase_totals.setdefault(kind, dict(line=number, first=int(first), last=0, windows=0, calls=0, total=0, phases=Counter()))
                    item.update(line=number, last=int(last), windows=item["windows"] + 1,
                                calls=item["calls"] + int(calls), total=item["total"] + int(total))
                    item["phases"].update({name: int(us) for name, us in re.findall(r"([\w-]+):(\d+)", phases)})
            if prefix.startswith("nvn.replay_progress "):
                text = prefix.strip()
                source_counters["progress"] = (number, text[:1024] + (" [truncated; inspect raw line]" if len(text) > 1024 else ""))
    result = []
    if heap_line:
        result.append(f"game.err:{heap_line}: runtime idle-heap growth reclamation attempts={heap_attempts}, returned={heap_bytes / 1048576:.1f}MiB; live owners retained, not total-memory acceptance")
    if budget_line:
        result.append(f"game.err:{budget_line}: live image target changes={budget_changes}, min={minimum_budget}, latest={latest_budget} bytes; zero retains protected active work, not zero VRAM usage")
    if ledger_line:
        selected = list(dict.fromkeys(first_candidates + list(candidates)))
        result.append(f"game.err:{ledger_line}: pending source ledger status={ledger_status or 'incomplete/unknown'}; first/latest stage candidates={selected}; NOT identified hang culprits; inspect full raw ledger")
    if fault_header:
        result.append(f"game.err:{fault_header[0]}: {fault_header[1]}; first failed verdict alone is not a hang diagnosis")
    result.extend(f"game.err:{line}: {text}" for line, text in source_counters.values())
    priority = {kind: i for i, kind in enumerate(("completion-prefix", "buffer-publication", "replay-job", "compute", "canonical-access", "native-stage", "native-draw", "texture-view"))}
    for kind in sorted(phase_totals, key=lambda kind: (priority.get(kind, len(priority)), kind)):
        item = phase_totals[kind]
        phases = ",".join(f"{name}:{us / 1e6:.3f}" for name, us in item["phases"].most_common(5))
        result.append(f"game.err:{item['line']}: phase total kind={kind} windows={item['windows']} interval_ms={item['first']}..{item['last']} calls={item['calls']} wall_s={item['total'] / 1e6:.3f} top_phases_wall_s={phases}; emitted windows only, nested/wait-inclusive, NOT additive CPU busy time or frame acceptance")
    return result


def collect(out, phase):
    details = logs(out, phase,
                ("nvn/", "native image", "canonical", "heap", "resident", "budget", "native Ampere access", "coherent resource"),
                ("host idle-heap release", "texture residency budget", "texture lru", "canonical"))
    if phase == "build":
        return details
    return memory(out) + _evidence(out) + details[-8:]
