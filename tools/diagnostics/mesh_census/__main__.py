"""Census of static ISBE input instructions in task/mesh sources requested by one run."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import struct

from .._native_sources import inventory_programs, observed_graphics, original_source, source_link


def _inputs(control, code):
    header_word = struct.unpack_from("<I", code)[0]
    graphics = (header_word & 31) in (1, 2) and (header_word >> 5) & 31 == 4
    head = 0x80 if graphics else 0
    end = struct.unpack_from("<I", control, 0x38)[0]
    if not head < end <= len(code) or end % 16:
        raise ValueError("invalid native instruction span")
    for at in range(head, end, 16):
        word = int.from_bytes(code[at:at + 16], "little")
        # Native stage-buffer load, region 3, from the input rather than output.
        if word & 0xFFF == 0x923 and (word >> 76) & 3 == 3 and not (word >> 79) & 1:
            base = (word >> 24) & 0xFF
            yield {
                "pc": at - head,
                "width_bits": 32 if (word >> 75) & 1 else 8,
                "base": "RZ" if base == 255 else f"R{base}",
                "byte_offset": (word >> 40) & 0xFFFFFF,
                "word": f"{word:032x}",
            }


def census(receipt, root, inventory=None):
    observed = observed_graphics(receipt)
    sources, missing = [], []
    for identity in observed:
        original = None
        try:
            original, linked_task = source_link(root, identity)
            control, code, task_id = original_source(root, original)
        except FileNotFoundError as exc:
            missing.append({"observed": identity, "original": original, "file": exc.filename})
            continue
        kind = control[0x56]
        if kind not in (6, 7):
            continue
        sources.append({
            "observed": identity,
            "original": original,
            "stage": "task" if kind == 6 else "mesh",
            "linked_task": linked_task,
            "task_id": f"{task_id:016x}" if task_id else None,
            "inputs": list(_inputs(control, code)),
        })

    if inventory is not None:
        matches = defaultdict(set)
        wanted = {(6 if row["stage"] == "task" else 7, row["original"]) for row in sources}
        for program, stages in inventory_programs(inventory):
            for stage in wanted.intersection(stages):
                matches[stage].add(program)
        for row in sources:
            kind = 6 if row["stage"] == "task" else 7
            row["archive_program_candidates"] = sorted(matches[(kind, row["original"])])

    totals, source_counts = Counter(), Counter()
    for row in sources:
        stage = row["stage"]
        keys = [(stage, i["width_bits"], i["base"], i["byte_offset"]) for i in row["inputs"]]
        totals.update(keys)
        source_counts.update(set(keys))
    return {
        "receipt": str(receipt),
        "native_source_root": str(root),
        "inventory": str(inventory) if inventory is not None else None,
        "observed_graphics_sources": len(observed),
        "resolved_graphics_sources": len(observed) - len(missing),
        "unresolved_graphics_sources": missing,
        "task_mesh_sources": sources,
        "input_classes": [
            {"stage": stage, "width_bits": width, "base": base, "byte_offset": offset,
             "instructions": count, "observed_sources": source_counts[(stage, width, base, offset)]}
            for (stage, width, base, offset), count in sorted(totals.items())
        ],
    }


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog="Archive candidates share an original source identity. They do not identify a draw. "
               "Exit 2 means some requested sources were unavailable.",
    )
    parser.add_argument("receipt", type=Path, help="observed-requests.json for the selected run")
    parser.add_argument("native_source_root", type=Path, help="cache containing native-direct/ and originals/")
    parser.add_argument("--inventory", type=Path, help="join static candidates from native-programs.inventory")
    args = parser.parse_args()
    try:
        report = census(args.receipt, args.native_source_root, args.inventory)
    except (OSError, ValueError, KeyError, struct.error) as exc:
        parser.exit(1, f"{parser.prog}: {exc}\n")
    print(json.dumps(report, indent=2))
    return 2 if report["unresolved_graphics_sources"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
