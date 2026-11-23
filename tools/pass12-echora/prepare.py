#!/usr/bin/env python3
"""Authenticate one selected PASS12 lowering and stage a shader-only build."""
import argparse
import io
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from shader_scan_formats import bounded, origin_link, source_record, u32, validate_native

REVISION = "e74dbd584d303dc4112d0f1025357d0d1ebea1cc"
SOURCE = "d55ebdbe35126662b3c640fda420c450a150ab7211f7cdfb3f572bee7550d589"
KEY = "8dfce7f9132caa46"
CRATES = ["crates/echora-shader", "crates/echora-shader-abi"]

WORKSPACE = """[workspace]
resolver = "3"
members = ["crates/echora-shader", "crates/echora-shader-abi"]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.88"
license = "GPL-3.0-or-later"
repository = "https://github.com/Mars7x/echora"
publish = false

[workspace.dependencies]
echora-shader-abi = { path = "crates/echora-shader-abi" }

[workspace.lints.rust]
unsafe_code = "deny"
"""


def verify(source_root, selection, *, require_builtin=True):
    original, task = origin_link(source_root, SOURCE)
    record = source_record(source_root, original)
    validate_native(record, SOURCE, task)
    code = bounded(selection / "code.bin", 0x40000)
    control = bounded(selection / "control.bin", 0x1000)
    c1 = bounded(selection / "c1.bin", 0x10000)
    selected = bounded(selection / "selected.spv", 16 << 20)
    declared = record["declared_gpu_bytes"]
    if control != record["declared_control"] or code != declared:
        raise ValueError("selected code/control do not match the authenticated Rust original")
    c1_size, c1_at = u32(control, 0x3c), u32(control, 0x40)
    if c1_size > 0x10000 or len(c1) != c1_size or c1_at + c1_size > len(declared):
        raise ValueError("selected bank 1 is outside the authenticated original")
    if c1 != declared[c1_at:c1_at + c1_size]:
        raise ValueError("selected bank 1 is not the authenticated original")
    key, stage, serial, indirect, _address = bounded(selection / "recorded.txt", 512).decode().split()
    if key != KEY or not re.fullmatch(r"[a-f0-9]+", stage) or int(serial) <= 0 or indirect != "indirect":
        raise ValueError("no selected and recorded indirect PASS12 stage")
    lower = bounded(selection.parent / f"stage-{stage}.lower", 512)
    fields = lower.split()
    if not fields or (require_builtin and fields[0] != b"builtin-compute-v1"):
        raise ValueError("selected PASS12 stage is not the built-in untyped compute variant")
    if len(selected) < 20 or len(selected) % 4 or u32(selected, 0) != 0x07230203:
        raise ValueError("invalid selected SPIR-V")
    return {"lower.txt": lower, "code.bin": code, "control.bin": control, "c1.bin": c1,
            "selected.spv": selected}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path, help="read-only Echora checkout")
    parser.add_argument("source_root", type=Path, help="Rust native-source store")
    parser.add_argument("selection", type=Path, help="private probe's selected directory")
    parser.add_argument("out", type=Path, help="new private build directory")
    args = parser.parse_args()
    try:
        root = args.out.resolve()
        if root.is_relative_to(args.reference.resolve()):
            raise ValueError("build destination is inside the read-only reference")
        payloads = verify(args.source_root, args.selection)
        archive = subprocess.check_output(
            ["git", "-C", str(args.reference), "archive", REVISION, "--", *CRATES]
        )
        os.umask(0o077)
        root.mkdir(mode=0o700)
        with tarfile.open(fileobj=io.BytesIO(archive)) as package:
            package.extractall(root, filter="data")
        (root / "Cargo.toml").write_text(WORKSPACE)
        (root / CRATES[0] / "examples/pass12_lower.rs").write_bytes(
            Path(__file__).with_name("lower.rs").read_bytes()
        )
        receipt = root / "selection"
        receipt.mkdir()
        for name, data in payloads.items():
            (receipt / name).write_bytes(data)
        print(f"staged {REVISION}; selected SPIR-V has not been reproduced yet")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, tarfile.TarError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
