#!/usr/bin/env python3
"""Compare static cooperative and scratch operations in two authentic artifacts."""
import argparse
from collections import Counter
import json
from pathlib import Path
import struct
import sys

sys.dont_write_bytecode = True

from shader_scan_formats import HEX, artifact_payload


def counts(path, fingerprint):
    payload, stage, spirv, _ = artifact_payload(path)
    if stage != 5 or payload[:32].hex() != fingerprint:
        raise ValueError("not the named compute artifact")
    n = len(spirv) // 4
    words = struct.unpack(f"<{n}I", spirv)
    kinds, constants, workgroup, bases = {}, {}, set(), {}
    loads, stores = [], []
    ops = Counter()
    at = 5
    while at < n:
        length, op = words[at] >> 16, words[at] & 65535
        if not length or at + length > n:
            raise ValueError("invalid SPIR-V instruction span")
        operands = words[at + 1:at + length]
        if op == 43 and len(operands) == 3:  # OpConstant
            constants[operands[1]] = operands[2]
        if op == 4456:  # OpTypeCooperativeMatrixKHR
            kinds[operands[0]] = constants[operands[5]]
        if op == 59 and operands[2] == 4:  # Workgroup OpVariable
            workgroup.add(operands[1])
        if op in (65, 66, 83):  # OpAccessChain, OpInBoundsAccessChain, OpCopyObject
            bases[operands[1]] = operands[2]
        if op == 4457:
            ops[("matrix_a_loads", "matrix_b_loads", "matrix_c_loads")[kinds[operands[0]]]] += 1
            loads.append(operands[2])
        if op == 62:
            stores.append(operands[0])
        ops["cooperative_stores"] += op == 4458
        ops["cooperative_mmas"] += op == 4459
        ops["control_barriers"] += op == 224
        at += length

    def root(pointer):
        while pointer in bases:
            pointer = bases[pointer]
        return pointer

    scratch = {root(pointer) for pointer in loads}
    if not scratch or not scratch <= workgroup:
        raise ValueError("cooperative matrix loads lack a proved workgroup scratch root")
    ops["scratch_scalar_stores"] = sum(root(pointer) in scratch for pointer in stores)
    return dict(words=n, fingerprint=fingerprint, **dict(ops)), ops


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for side in ("baseline", "candidate"):
        parser.add_argument(side, type=Path, help="ordinary typed .spv-cache record")
        parser.add_argument(side + "_fingerprint", help="fingerprint from joined recipe/issue evidence")
    args = parser.parse_args()
    try:
        if not all(HEX.fullmatch(fp) for fp in (args.baseline_fingerprint, args.candidate_fingerprint)):
            raise ValueError("expected complete lowercase fingerprints")
        base, left = counts(args.baseline, args.baseline_fingerprint)
        candidate, right = counts(args.candidate, args.candidate_fingerprint)
        print(json.dumps(dict(baseline=base, candidate=candidate,
                              delta={op: right[op] - left[op] for op in sorted(left.keys() | right.keys())}),
                         indent=2))
    except (OSError, ValueError, KeyError, IndexError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
