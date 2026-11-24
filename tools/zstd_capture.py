#!/usr/bin/env python3
"""Summarize bounded original Zstd call observations without printing payloads."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct

MAIN_SHA256 = "ca344998b12a1b9c98444162dde46f9f6a53326e6107434bc42dfae2bc4a5eb4"
SDK_SHA256 = "3256a316e02a1d7e9349172de7ece03b3771948e85f5a09a6f81651f73e9e9fc"
ENTRIES = {0x70000F02E0: "sequence", 0x70000F0860: "huffman4x1"}
MAX_BYTES = 2 << 20
REGISTERS = [f"x{i}" for i in range(32)] + [
    "sp", "pc", "nzcv", "tpidr", "tpidrro", "exclusive_address", "exclusive_value",
    "thread", "fpcr", "fpsr", "exclusive_value_high", "guest_jumps", "gpu_operand_page",
]


class Reader:
    def __init__(self, path):
        if path.stat().st_size > 2 * MAX_BYTES + 32768:
            raise ValueError(f"oversized capture: {path.name}")
        self.data = path.read_bytes()
        self.at = 0

    def take(self, size):
        end = self.at + size
        if size < 0 or end > len(self.data):
            raise ValueError("truncated original capture")
        result = self.data[self.at:end]
        self.at = end
        return result

    def number(self):
        return struct.unpack("<Q", self.take(8))[0]

    def blob(self, maximum):
        size = self.number()
        if size > maximum:
            raise ValueError("capture field exceeds format bound")
        return self.take(size)

    def registers(self):
        raw = self.blob(872)
        if len(raw) != 872:
            raise ValueError("incompatible original register record")
        result = dict(zip(REGISTERS, struct.unpack("<45Q", raw[:360]), strict=True))
        result.update({f"v{i}": int.from_bytes(raw[360 + i * 16:376 + i * 16], "little")
                       for i in range(32)})
        return result

    def memory(self):
        flag = self.number()
        if flag == 0:
            return {"declined": self.blob(128).decode("ascii")}
        if flag != 1:
            raise ValueError("invalid memory observation marker")
        count = self.number()
        if not 1 <= count <= 32:
            raise ValueError("invalid memory span count")
        spans = []
        total = 0
        for _ in range(count):
            span = {"label": self.blob(512).decode("ascii"), "address": self.number(),
                    "reservation": self.number(), "offset": self.number(), "topology": self.number()}
            span["bytes"] = self.blob(MAX_BYTES)
            total += len(span["bytes"])
            if total > MAX_BYTES:
                raise ValueError("memory observation exceeds total bound")
            spans.append(span)
        return {"spans": spans}


def differences(before, after):
    if len(before) != len(after):
        raise ValueError("original selected span size changed")
    count, first, last = 0, None, None
    for offset, (old, new) in enumerate(zip(before, after, strict=True)):
        if old != new:
            count += 1
            if first is None:
                first = offset
            last = offset
    return {"changed_bytes": count, "first_changed_offset": first, "last_changed_offset": last,
            "before_sha256": hashlib.sha256(before).hexdigest(),
            "after_sha256": hashlib.sha256(after).hexdigest()}


def read_call(path):
    reader = Reader(path)
    if reader.take(8) != b"ZSTDCAP1":
        raise ValueError("incompatible original capture")
    identifier, entry = reader.number(), reader.number()
    if not 1 <= identifier <= 18 or entry not in ENTRIES:
        raise ValueError("unqualified original observation entry")
    before, memory = reader.registers(), reader.memory()
    if before["pc"] != entry:
        raise ValueError("observation did not start at its qualified original entry")
    returned = reader.number()
    if returned not in (0, 1):
        raise ValueError("invalid return observation marker")
    result = {"id": identifier, "kind": ENTRIES[entry], "entry": hex(entry),
              "returned": bool(returned), "entry_memory": memory.get("declined", "captured")}
    if returned:
        after, output = reader.registers(), reader.memory()
        result.update({
            "published_pc": hex(after["pc"]), "return_value": hex(after["x0"]),
            "return_link_register": hex(after["x30"]),
            "error_return": after["x0"] > (1 << 64) - 120,
            "link_register_preserved": after["x30"] == before["x30"],
            "sp_preserved": after["sp"] == before["sp"],
            "continuation_owner_preserved": after["guest_jumps"] == before["guest_jumps"],
            "exit_memory": output.get("declined", "captured"),
            "register_changes": {name: [hex(value), hex(after[name])]
                                 for name, value in before.items() if after[name] != value},
        })
        if "spans" in memory and "spans" in output:
            if len(memory["spans"]) != len(output["spans"]):
                raise ValueError("selected original span inventory changed")
            changes = []
            for old, new in zip(memory["spans"], output["spans"], strict=True):
                keys = ("label", "address", "reservation", "offset", "topology")
                if any(old[key] != new[key] for key in keys):
                    raise ValueError("capture reused a changed original memory owner")
                changes.append({"label": old["label"], "address": hex(old["address"]),
                                "size": len(old["bytes"]), **differences(old["bytes"], new["bytes"])})
            result["memory_changes"] = changes
    if reader.at != len(reader.data):
        raise ValueError("unconsumed original capture bytes")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--out", type=Path, help="new private analysis JSON, defaults to capture directory")
    args = parser.parse_args()
    receipt = json.loads((args.directory / "capture.json").read_text())
    # Keep the same complete-file qualification as the capture owner.
    expected = MAIN_SHA256
    if receipt.get("main_sha256") != expected or receipt.get("replacement_enabled") is not False:
        raise ValueError("capture lacks the qualified original image or ran a replacement")
    provenance = (args.directory / "provenance.txt").read_text().splitlines()
    if f"exefs main {expected}" not in provenance or f"exefs sdk {SDK_SHA256}" not in provenance:
        raise ValueError("capture provenance does not bind the complete original main")
    declared = receipt.get("records", [])
    if (len(declared) > 18 or any(not isinstance(row.get("id"), int) or not 1 <= row["id"] <= 18
                                for row in declared)
            or len({row["id"] for row in declared}) != len(declared)):
        raise ValueError("invalid bounded call inventory")
    calls = []
    for row in declared:
        call = read_call(args.directory / f'call-{row["id"]:02}.bin')
        if call["id"] != row["id"] or call["entry"] != row["entry"]:
            raise ValueError("original call and owner receipt disagree")
        calls.append(call)
    summary = {
        "schema": 1, "original_main_sha256": expected, "replacement_enabled": False,
        "attempted": receipt["attempted"], "declined": receipt["declined"],
        "callback_panics": receipt["callback_panics"], "calls": calls,
        "limits": "Selected CPU-owned ranges only. Concurrent native stores are not frozen. "
                  "Missing return observations do not establish error results or mutations.",
    }
    out = args.out or args.directory / "analysis.json"
    descriptor = os.open(out, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as stream:
        json.dump(summary, stream, indent=2)
        stream.write("\n")
    print(json.dumps({
        "calls": len(calls), "returned": sum(call["returned"] for call in calls),
        "complete_selected_memory": sum(call.get("exit_memory") == "captured" for call in calls),
        "original_error_returns": sum(call.get("error_return", False) for call in calls),
        "callback_panics": receipt["callback_panics"], "private_analysis": str(out),
    }))


if __name__ == "__main__":
    main()
