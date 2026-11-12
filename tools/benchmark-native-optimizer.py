#!/usr/bin/env python3
"""Inspect maintained SPIRV-Tools -O on explicit captured native modules, no GPU."""
import argparse
import json
from pathlib import Path
import struct
import subprocess
import time


def metrics(data):
    words = struct.unpack(f"<{len(data) // 4}I", data)
    counts = {}
    local_variables = 0
    at = 5
    while at < len(words):
        size, opcode = words[at] >> 16, words[at] & 0xffff
        if not size or at + size > len(words):
            raise ValueError("malformed actual SPIR-V instruction")
        counts[opcode] = counts.get(opcode, 0) + 1
        if opcode == 59 and words[at + 3] == 7:
            local_variables += 1
        at += size
    return dict(bytes=len(data), instructions=sum(counts.values()),
                function_variables=local_variables, loads=counts.get(61, 0),
                stores=counts.get(62, 0), phi=counts.get(245, 0),
                control_barriers=counts.get(224, 0),
                memory_barriers=counts.get(225, 0),
                atomics=sum(counts.get(op, 0) for op in range(227, 243)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("modules", type=Path, nargs="+")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--seconds", type=float, default=55)
    parser.add_argument("--local-redundancy", action="store_true",
                        help="replace global redundancy passes in the installed -O list")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    started = time.monotonic()
    options = ["-O"]
    if args.local_redundancy:
        help_text = subprocess.check_output(["spirv-opt", "--help"], text=True)
        macro = help_text.split("  -O\n", 1)[1].split("  -Os\n", 1)[0]
        passes = [line.strip() for line in macro.splitlines() if line.startswith("\t")]
        if not passes or "redundancy-elimination" not in passes:
            raise ValueError("installed optimizer does not expose its maintained -O pipeline")
        options = ["--" + ("local-redundancy-elimination" if name == "redundancy-elimination"
                           else name) for name in passes]
    report = []
    for index, module in enumerate(args.modules):
        data = module.read_bytes()
        output = args.output / f"{index}-{module.parent.name}.spv"
        began = time.monotonic()
        row = dict(input=str(module), output=str(output), before=metrics(data),
                   policy="maintained-O/local-redundancy" if args.local_redundancy else "maintained-O")
        try:
            optimized = subprocess.run(
                ["spirv-opt", "--target-env=vulkan1.4", "--preserve-bindings",
                 "--preserve-interface", "--preserve-spec-constants", *options,
                 str(module), "-o", str(output)],
                capture_output=True, text=True,
                timeout=max(0.01, args.seconds - (began - started)), check=True)
            row["seconds"] = time.monotonic() - began
            subprocess.run(["spirv-val", "--target-env", "vulkan1.4", str(output)],
                           capture_output=True, text=True, check=True,
                           timeout=max(0.01, args.seconds - (time.monotonic() - started)))
            row.update(status="validated", after=metrics(output.read_bytes()),
                       diagnostics=optimized.stderr)
        except (subprocess.SubprocessError, OSError) as error:
            diagnostics = getattr(error, "stderr", None)
            if isinstance(diagnostics, bytes):
                diagnostics = diagnostics.decode(errors="replace")
            row.update(status="failed_or_budget_exhausted", error=str(error),
                       diagnostics=diagnostics)
            raise
        finally:
            report.append(row)
            print(json.dumps(row), flush=True)
            (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
