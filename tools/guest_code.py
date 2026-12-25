#!/usr/bin/env python3
"""Name game code addresses and show the original instructions.

  guest_code.py ADDRESS...            the function each address is in
  guest_code.py --code [N] ADDRESS    N instructions (48) from ADDRESS on
  guest_code.py --find TEXT           functions whose readable name has TEXT

Addresses are the ones the lifted library uses, also as cg_core_<address>.
"""
import bisect
import re
import struct
import subprocess
import sys
from pathlib import Path

EXEFS = Path(__file__).resolve().parent.parent / "private-game/oot-update/exefs"
MODULES = ["main", "subsdk0", "sdk"]
FIRST_BASE = 0x70_0000_0000
MODULE_ALIGN = 0x20_0000


class Module:
    def __init__(self, name, base):
        self.name, self.base = name, base
        raw = (EXEFS / name).read_bytes()
        words = struct.unpack_from("<64I", raw)
        segments = [words[4 + 4 * i:7 + 4 * i] for i in range(3)]
        bss = words[15]
        end = segments[2][1] + segments[2][2]
        self.image = bytearray(end)
        for offset, address, size in segments:
            self.image[address:address + size] = raw[offset:offset + size]
        self.size = (end + bss + MODULE_ALIGN - 1) & -MODULE_ALIGN
        self.symbols = self.read_symbols()

    def read_symbols(self):
        header = struct.unpack_from("<I", self.image, 4)[0]
        dynamic = header + struct.unpack_from("<i", self.image, header + 4)[0]
        tags = {}
        while True:
            tag, value = struct.unpack_from("<QQ", self.image, dynamic)
            if tag == 0:
                break
            tags[tag] = value
            dynamic += 16
        strings, table = tags[5], tags[6]
        found = {}
        for at in range(table, strings if strings > table else len(self.image), 24):
            name, info, _, section, value, size = struct.unpack_from("<IBBHQQ", self.image, at)
            if name >= tags[10] or info & 15 > 10:
                break
            if section and info & 15 in (0, 2):
                end = self.image.index(0, strings + name)
                found[value] = (self.image[strings + name:end].decode(), size)
        return sorted((self.base + a, n, s) for a, (n, s) in found.items())


def load():
    out, base = [], FIRST_BASE
    for name in MODULES:
        out.append(Module(name, base))
        base += out[-1].size
    return out


def demangle(names):
    return subprocess.run(["c++filt"], input="\n".join(names), text=True, capture_output=True).stdout.splitlines()


def owner(modules, address):
    for m in modules:
        if m.base <= address < m.base + m.size:
            return m
    sys.exit(f"{address:#x} is not game code")


def main(arguments):
    if not arguments or arguments[0] in ("-h", "--help"):
        sys.exit(__doc__)
    modules = load()
    if arguments[0] == "--find":
        for m in modules:
            for (address, _, _), name in zip(m.symbols, demangle([s[1] for s in m.symbols])):
                if arguments[1] in name:
                    print(f"{address:#x} {m.name} {name}")
        return
    count = 0
    if arguments[0] == "--code":
        arguments.pop(0)
        count = int(arguments.pop(0)) if len(arguments) > 1 else 48
    for text in arguments:
        address = int(re.sub(r"^.*_|^0x", "", text), 16)
        m = owner(modules, address)
        at = bisect.bisect_right([s[0] for s in m.symbols], address) - 1
        where = f"{m.name}+{address - m.base:#x}"
        if at >= 0:
            start, name, size = m.symbols[at]
            inside = "" if address < start + max(size, 4) else " (past its end)"
            where += f" {demangle([name])[0]}+{address - start:#x}{inside}"
        print(f"{address:#x} {where}")
        if count:
            code = m.image[address - m.base:address - m.base + 4 * count]
            listing = subprocess.run(
                ["llvm-mc", "--disassemble", "--triple=aarch64", "--mattr=+v8.5a,+crypto"],
                input=" ".join(f"0x{b:02x}" for b in code), text=True, capture_output=True).stdout
            lines = [l.strip() for l in listing.splitlines() if l.startswith("\t") and not l.startswith("\t.")]
            for i, line in enumerate(lines):
                print(f"  {address + 4 * i:#x}  {line}")


if __name__ == "__main__":
    main(sys.argv[1:])
