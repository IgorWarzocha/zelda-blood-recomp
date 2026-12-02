"""Prepare offline fragment A/B cache overrides and mount them in a private profile."""

import argparse
from collections import defaultdict
import json
import math
from pathlib import Path
import re
import struct
import subprocess
import tempfile

from ._native_sources import inventory_programs, original_source, source_link
from ._shader_overlay import DIAGNOSTICS, run
from .shader_records import command, encode_fragment, fragment_artifact, key, rgb_recipes


def tag_rgb(asm, bound, location, rgb):
    locs = re.findall(r"^\s*OpDecorate (%\d+) Location (\d+)$", asm, re.M)
    comps = dict(re.findall(r"OpDecorate (%\d+) Component ([0-3])\b", asm))
    outputs = dict(re.findall(r"(%\d+) = OpVariable (%\d+) Output\b", asm))
    floats = set(re.findall(r"(%\d+) = OpTypeFloat 32\b", asm))
    pointers = dict(re.findall(r"(%\d+) = OpTypePointer Output (%\d+)", asm))
    slots = {}
    for var, loc in locs:
        if int(loc) != location or var not in outputs:
            continue
        comp = int(comps.get(var, 0))
        if comp == 3:
            continue
        ty = pointers.get(outputs[var])
        if ty not in floats or comp in slots:
            raise ValueError("RGB tag requires unique scalar f32 outputs")
        slots[comp] = (var, ty)
    if set(slots) != {0, 1, 2}:
        raise ValueError(f"location {location} does not have three scalar RGB outputs")
    constants, edits = [], 0
    for comp, (var, ty) in sorted(slots.items()):
        value = f"%{bound + comp}"
        constants.append(f" {value} = OpConstant {ty} {rgb[comp]:.9g}\n")
        asm, count = re.subn(r"(\bOpStore " + var + r" )%\d+\b", r"\g<1>" + value, asm)
        if count == 0:
            raise ValueError(f"RGB component {comp} has no direct output store")
        edits += count
    entry = re.search(r"^[ \t]*%\d+ = OpFunction\b", asm, re.M)
    if entry is None:
        raise ValueError("SPIR-V has no function")
    return asm[:entry.start()] + "".join(constants) + asm[entry.start():], edits


def guest_compare(root, digest, pc):
    ctl, code, _ = original_source(root, digest)
    end = struct.unpack_from("<I", ctl, 0x38)[0]
    if end > len(code) or end % 16 or pc < 0x80 or pc % 16 or pc + 16 > end:
        raise ValueError(f"{pc:#x} is not an original graphics instruction offset")
    word = int.from_bytes(code[pc:pc + 16], "little")

    def bits(offset, size):
        return word >> offset & ((1 << size) - 1)

    # Register-register FSET.BF.GT, with unmodified operands.
    if (bits(0, 12), bits(76, 4), bits(62, 2), bits(72, 2)) != (0x20a, 4, 0, 0):
        raise ValueError(f"{pc:#x} is not a plain register-register FSET.BF.GT")
    regs = tuple(bits(o, 8) for o in (16, 24, 32))
    # The lowered match is by operand/local signature. A second guest FSET
    # on the same registers would make that signature ambiguous.
    mask = ((1 << 40) - 1) & ~(15 << 12)
    if sum((int.from_bytes(code[i:i + 16], "little") & mask) == (word & mask)
           for i in range(0x80, end, 16)) != 1:
        raise ValueError(f"{pc:#x}: duplicate original FSET operand signature")
    return regs


def compare_zero(asm, regs):
    rows = asm.splitlines()
    tokens = [line.split() for line in rows]
    ids = {row[0]: row[2:] for row in tokens if len(row) > 2 and row[1] == "="}
    # Current native compiler allocates the entry function's register variables
    # contiguously in architectural register order. Decline if the shape changed.
    variables = [row[0] for row in tokens if row[2:3] == ["OpVariable"] and row[-1] == "Function"]
    if not variables:
        raise ValueError("no function-local registers")
    base = int(variables[0][1:])
    for index in range(max(regs) + 1):
        if index >= len(variables) or variables[index] != f"%{base + index}":
            raise ValueError("expected contiguous architectural locals")
    dst, lhs, rhs = [variables[r] for r in regs]

    def register(value):
        # Native operand loads may pass through bitcasts or denormal selects.
        for _ in range(8):
            row = ids.get(value, [])
            if not row:
                return None
            if row[0] == "OpLoad":
                return row[2]
            if row[0] not in ("OpBitcast", "OpSelect"):
                return None
            value = row[-1]
        return None

    matches = []
    for i, row in enumerate(tokens[:-3]):
        if len(row) != 6 or row[2] != "OpFOrdGreaterThan":
            continue
        if (register(row[4]), register(row[5])) != (lhs, rhs):
            continue
        pred, select, store = tokens[i + 1:i + 4]
        if len(pred) != 6 or pred[2] != "OpLogicalAnd" or pred[4] != row[0]:
            continue
        if len(select) != 7 or select[2] != "OpSelect" or select[4] != pred[0]:
            continue
        if store != ["OpStore", dst, select[0]]:
            continue
        one, zero = (ids.get(v, []) for v in select[5:7])
        if one != ["OpConstant", select[3], "1065353216"] and one != [
            "OpConstant", select[3], "0x3f800000"
        ]:
            continue
        if zero != ["OpConstant", select[3], "0"]:
            continue
        matches.append((i + 2, f" {select[0]} = OpCopyObject {select[3]} {select[6]}"))
    if len(matches) != 1:
        raise ValueError(f"expected one lowered numeric GT publication for R{regs}, got {len(matches)}")
    index, replacement = matches[0]
    rows[index] = replacement
    return "\n".join(rows) + "\n", 1


def selection(root, paths, groups, compares):
    owners = defaultdict(set)
    if groups:
        for name, stages in inventory_programs(root / "native-programs.inventory"):
            if any(name.startswith(prefix) for prefix in groups):
                for stage, digest in stages:
                    if stage == 4:
                        owners[digest].add(name)
    selected = {}
    covered = set()
    for path in paths:
        with path.open() as stream:
            for line in stream:
                row = json.loads(line)
                kind, request = row["request"].split("\t")
                if kind != "graphics":
                    continue
                inputs = [p for p in map(Path, row.get("inputs", []))
                          if p.parent == Path("originals") and p.suffix == ".source"]
                if len(inputs) != 1:
                    continue
                original_key = key(inputs[0].stem)
                source = key(row["source"])
                group = {prefix for prefix in groups
                         if any(name.startswith(prefix) for name in owners.get(original_key, ()))}
                if len(group) > 1 and len({groups[p] for p in group}) > 1:
                    raise ValueError(f"{source} belongs to multiple different RGB groups: {sorted(group)}")
                selector = sorted(group) if groups else [source] if source in compares else []
                if not selector:
                    continue
                covered.update(selector)
                if source_link(root, source)[0] != original_key:
                    raise ValueError(f"{source}: selection original does not match source link")
                op = ("rgb", groups[selector[0]]) if groups else ("compare-zero", compares[source])
                record = (key(row["canonical"]), source, original_key, row.get("fingerprint"), op)
                previous = selected.setdefault(key(request), record)
                if previous != record:
                    raise ValueError(f"{request}: conflicting exact selections")
    missing = set(groups or compares) - covered
    if missing:
        raise ValueError(f"no exact selection for {', '.join(sorted(missing))}")
    return selected


def prepare(args, root, out, requests):
    recipes = rgb_recipes(root, set(requests), args.location) if not args.no_recipe_filter else {}
    filtered_requests = [] if args.no_recipe_filter else sorted(requests.keys() - recipes.keys())
    failures, records, encoded = [], [], {}
    for request, (canonical, source, digest, expected_fp, op) in sorted(requests.items()):
        if not args.no_recipe_filter and request not in recipes:
            continue
        try:
            cache_key = (canonical, source, digest, op)
            if cache_key not in encoded:
                spirv, abi_stage, meta, baseline = fragment_artifact(root, canonical)
                asm = command(["spirv-dis", "--raw-id", "-", "-o", "-"], spirv).decode()
                if op[0] == "rgb":
                    bound = struct.unpack_from("<I", spirv, 12)[0]
                    edited, count = tag_rgb(asm, bound, args.location, op[1])
                else:
                    edited, count = compare_zero(asm, guest_compare(root, digest, op[1]))
                changed = command(["spirv-as", "--target-env", "vulkan1.3",
                                   "--preserve-numeric-ids", "-", "-o", "-"], edited.encode())
                command(["spirv-val", "--target-env", "vulkan1.3", "-"], changed)
                artifact, candidate = encode_fragment(canonical, changed, abi_stage, meta)
                if candidate == baseline:
                    raise ValueError("transform did not change fragment fingerprint")
                encoded[cache_key] = artifact, candidate, baseline, count
            artifact, candidate, baseline, count = encoded[cache_key]
            if expected_fp and key(expected_fp) != baseline:
                raise ValueError("retained fragment fingerprint differs from selection")
        except (ValueError, struct.error, OSError) as error:
            failures.append(dict(request=request, key=canonical, error=str(error)))
            continue
        records.append(dict(request=request, key=canonical, source=source, original=digest,
                            original_fingerprint=baseline, fingerprint=candidate,
                            recipes=recipes.get(request, []), stores=count, transform=op))
    if not records or failures and not args.allow_partial:
        for failure in failures:
            print(f"{failure['request']}: {failure['error']}")
        raise ValueError(f"no overlay published: {len(records)} validated, {len(failures)} failed, "
                         f"{len(filtered_requests)} filtered by recipes")
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".shader-ab-", dir=out.parent) as temp:
        staging = Path(temp) / "result"
        target = staging / "upper/shader-cache/native-source/native-artifacts"
        target.mkdir(mode=0o700, parents=True)
        written = {}
        for row in records:
            canonical = row["key"]
            candidate = row["fingerprint"]
            if canonical in written:
                if written[canonical] != candidate:
                    raise ValueError(f"{canonical}: conflicting overrides for one artifact")
                continue
            artifact = encoded[(canonical, row["source"], row["original"], row["transform"])][0]
            path = target / (canonical + ".spv-cache")
            path.write_bytes(artifact)
            path.chmod(0o600)
            written[canonical] = candidate
        (staging / "manifest.json").write_text(json.dumps(
            dict(native_source=str(root), selection=list(map(str, args.selection)),
                 location=args.location, recipe_filter=not args.no_recipe_filter,
                 filtered_requests=filtered_requests, records=records, failures=failures),
            indent=2) + "\n")
        staging.chmod(0o700)
        staging.rename(out)
    print(f"{out}: {len(records)} requests, {len(written)} artifacts, "
          f"{len(filtered_requests)} filtered, {len(failures)} failed")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest="action", required=True)
    overlay = sub.add_parser("overlay", help="mount and check the override, or hand it to the game runner")
    overlay.add_argument("--output", required=True, type=Path, help="prepared result directory")
    overlay.add_argument("--check", action="store_true", help="verify the private mount without launching")
    overlay.add_argument("run_args", nargs=argparse.REMAINDER)
    parser = sub.add_parser("prepare", help="generate a private fragment override and manifest")
    parser.add_argument("--native-source", required=True, type=Path)
    parser.add_argument("--selection", required=True, action="append", type=Path,
                        help="exact offline selection JSONL (repeatable)")
    parser.add_argument("--output", required=True, type=Path, help="new directory under build/diagnostics")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--rgb", action="append", metavar="ARCHIVE_PREFIX=R,G,B")
    mode.add_argument("--compare-zero", action="append", metavar="FULL_SOURCE_KEY=GUEST_PC")
    parser.add_argument("--location", type=int, choices=range(8), default=0)
    parser.add_argument("--no-recipe-filter", action="store_true",
                        help="include selected requests without a retained RGB-write recipe")
    parser.add_argument("--allow-partial", action="store_true",
                        help="publish validated subset and record transformation failures")
    args = cli.parse_args()
    try:
        if args.action == "overlay":
            run(args)
            return
        root = args.native_source.resolve(strict=True)
        out = args.output.resolve()
        if (not out.is_relative_to(DIAGNOSTICS) or out == DIAGNOSTICS or out.exists()
                or out.is_relative_to(root)):
            raise ValueError("output must be a new directory under build/diagnostics, outside the source tree")
        groups = {}
        compares = {}
        for entry in args.rgb or ():
            prefix, values = entry.split("=", 1)
            rgb = tuple(float(v) for v in values.split(","))
            if not prefix or prefix in groups or len(rgb) != 3 or not all(
                math.isfinite(v) and 0 <= v <= 1 for v in rgb
            ):
                raise ValueError(f"expected unique ARCHIVE_PREFIX=R,G,B with unit RGB: {entry}")
            groups[prefix] = rgb
        for entry in args.compare_zero or ():
            source, pc = entry.split("=", 1)
            if source in compares:
                raise ValueError(f"duplicate comparison source {source}")
            compares[key(source)] = int(pc, 0)
        requests = selection(root, args.selection, groups, compares)
        prepare(args, root, out, requests)
    except (KeyError, OSError, ValueError, struct.error, subprocess.CalledProcessError) as error:
        cli.exit(2, f"{cli.prog}: {error}\n")


if __name__ == "__main__":
    main()
