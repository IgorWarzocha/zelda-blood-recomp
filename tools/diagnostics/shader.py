"""Current compiler/preparation evidence and exact shader-fault routing."""
import re

from ._shared import logs
from ._workload import gpu_lines


FAULT = re.compile(
    r"(executed native Ampere access has no coherent resource|"
    r"native Ampere fault verdict allocation cookie mismatch): "
    r"stage=(\w+) source=([0-9a-f]{64})"
    r"(?: misses=(\d+) first_address=(0x[0-9a-f]+) "
    r"native_site=\+(0x[0-9a-f]+) access=(0x[0-9a-f]+) bytes=(\d+))?"
)


def _faults(out):
    path = out / "game.err"
    if not path.exists():
        return ["game.err: unavailable; shader execution evidence unknown."]
    fault = compiler = ledger_line = ledger_status = None
    with path.open(errors="replace") as source:
        number = 0
        while True:
            raw = source.readline(4096)
            if not raw:
                break
            number += 1
            carry = ""
            compiler_source = "unknown"
            while raw:
                # Escaped physical incident lines can exceed 4 MiB. Scan them
                # without retaining the full context or losing nested source IDs.
                chunk = carry + raw
                for found in FAULT.finditer(chunk):
                    if "cookie mismatch" in found[1] or found[4] is not None:
                        fault = (number, found.groups())
                for found in re.finditer(r'original native source=\[([0-9a-f, ]+)\]|native Ampere compilation: ([^"\\\n]{1,180})', chunk):
                    if found[1] is not None:
                        compiler_source = "".join(re.findall(r"\b[0-9a-f]{2}\b", found[1]))
                    else:
                        compiler = (number, compiler_source, found[2])
                if "immutable_pending_source_ledger" in chunk:
                    ledger_line = number
                status = re.search(r"ledger_pending_entries=(\d+) text_truncated=(true|false)", chunk)
                if status:
                    ledger_status = status.groups()
                if raw.endswith("\n"):
                    break
                carry = chunk[-512:]
                raw = source.readline(4096)
    result = []
    if compiler:
        line, digest, reason = compiler
        result.append(f"game.err:{line}: COMPILER REJECTED source={digest}: {reason}; this compile error is distinct from pending-stage candidates.")
    if fault:
        line, (kind, stage, digest, misses, address, site, access, size) = fault
        identity = f"game.err:{line}: stage={stage} source={digest}"
        if "cookie mismatch" in kind:
            result.append(f"{identity}: UNTRUSTED verdict; stale cookie bytes are not executed-access evidence and do not identify the hang source.")
        else:
            result.append(f"{identity}: executed access site=+{site} guest={address} access={access} bytes={size} misses={misses}; trace source/operands versus admitted map, do not widen guards.")
        if "cookie mismatch" in kind and not ledger_line:
            result.append("game.err: pending-source ledger absent; first failed verdict and last CPU-created pipeline cannot identify hung submitted work.")
    if ledger_line:
        result.append(f"game.err:{ledger_line}: immutable pending-source ledger entries/truncated={ledger_status or 'unknown/incomplete'}; inspect its actual stage/source and recorded/submitted launch facts (candidate set, NOT hang attribution).")
    return result


def collect(out, phase):
    excerpts = logs(out, phase,
                    ("ampere-spirv/", "shader/") if phase == "build" else
                    ("source compilation joined", "native Ampere access", "pipeline preparation finished", "native-compute preparation joined", "SPIR-V validation failed"),
                    ("source compilation joined", "native-compute preparation joined", "pipeline preparation finished"))
    if phase == "build":
        return excerpts
    return _faults(out) + gpu_lines(out) + excerpts
