#!/usr/bin/env python3
"""Compare the Blood and Rust Ampere compilers over retained original shaders.

Valid SPIR-V is not evidence of a correct lowering, so besides exit status and
spirv-val this reports SPIR-V opcodes that Rust emits and Blood never does.

  (cd blood && blood build ampere_scan.main --release -o ../build/blood/ampere-scan)
  cargo build --release -p ampere-spirv
  tools/shader_parity.py <archive-sources.sqlite> [--count N]

With --analysis it instead compares the source analysis field by field.

Rebuild both compilers first; a stale Rust binary reports false differences.
Extracted shaders are game data and stay in a temporary directory.
"""
import argparse
import collections
import concurrent.futures
import pathlib
import random
import re
import sqlite3
import struct
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent


def sample(store, out, count):
    db = sqlite3.connect(f"file:{store}?mode=ro", uri=True)
    digests = [row[0] for row in db.execute("select digest from originals order by digest")]
    random.Random(1224).shuffle(digests)
    names = []
    for digest in digests:
        if len(names) == count:
            break
        blob = db.execute("select payload from originals where digest=?", (digest,)).fetchone()[0]
        control, code, task, _ = struct.unpack_from("<QQQQ", blob, 40)
        if blob[:8] != b"TKNOR001" or task:
            continue  # paired mesh stages need their task program
        name = digest.hex()
        (out / f"{name}.control").write_bytes(blob[72 : 72 + control])
        (out / f"{name}.code").write_bytes(blob[72 + control : 72 + control + code])
        names.append(name)
    return names


def opcodes(path):
    data = path.read_bytes()
    words = struct.unpack(f"<{len(data) // 4}I", data)
    counts, at = collections.Counter(), 5
    while at < len(words):
        counts[words[at] & 0xFFFF] += 1
        at += max(words[at] >> 16, 1)
    return counts


def run(command, output):
    done = subprocess.run([*command, str(output)], capture_output=True, text=True, timeout=120)
    if done.returncode:
        return None, (done.stderr.strip().splitlines() or [f"exit {done.returncode}"])[-1]
    valid = subprocess.run(["spirv-val", "--target-env", "vulkan1.4", str(output)], capture_output=True)
    return opcodes(output), "valid" if valid.returncode == 0 else "invalid SPIR-V"


FIELDS = """program constants native_constants qualified_constant_bytes first_instance_constant
compute_group_reads mesh_group_reads constant_read_ranges images metadata_queries sampled_aux_dimensions
global_access ssbo_hint_slots ssbo_direct_targets""".split()
TYPES = {"Some", "value", "Analysis", "ProgramInfo", "DriverLayout", "ConstantUse", "ImageUse", "SsboDirectTarget", "U32Range"}


def analysis(command):
    """Splits either compiler's debug print into comparable tokens per field."""
    done = subprocess.run(command, capture_output=True, text=True, timeout=120)
    if done.returncode:
        return None
    text = re.sub(r"(\d+)\.\.(\d+)", r"start \1 end \2", done.stdout)
    text = re.sub(r"\b(?:[A-Za-z_]\w*\.)+([A-Z]\w*)", r"\1", text)
    fields, order, current = {}, iter(FIELDS), None
    upcoming = next(order)
    for token in re.findall(r"[A-Za-z_]\w*|-?\d+", text):
        if token == upcoming:
            current, upcoming = token, next(order, None)
            fields[current] = []
        elif current and token not in TYPES:
            fields[current].append(token)
    return fields


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("store")
    parser.add_argument("--count", type=int, default=2000)
    parser.add_argument("--blood", default=ROOT / "build/blood/ampere-scan")
    parser.add_argument("--rust", default=ROOT / "target/release/ampere-spirv")
    parser.add_argument("--analysis", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="shader-parity-") as scratch:
        out = pathlib.Path(scratch)
        names = sample(args.store, out, args.count)

        if args.analysis:

            def fields(name):
                source = ["inspect", str(out / f"{name}.control"), str(out / f"{name}.code")]
                blood, rust = analysis([args.blood, *source]), analysis([args.rust, *source])
                if blood is None or rust is None:
                    return ["failed to analyze"] if blood != rust else []
                return [field for field in FIELDS if blood.get(field) != rust.get(field)]

            with concurrent.futures.ThreadPoolExecutor() as pool:
                results = list(pool.map(fields, names))
            print(f"{sum(not r for r in results)} of {len(names)} identical")
            for field, count in collections.Counter(f for r in results for f in r).most_common():
                print(f"{count:6} {field}")
            return

        def compare(name):
            source = [str(out / f"{name}.control"), str(out / f"{name}.code")]
            blood = run([args.blood, *source], out / f"{name}.b.spv")
            rust = run([args.rust, "native", *source], out / f"{name}.r.spv")
            for product in out.glob(f"{name}.*"):
                product.unlink()
            return blood, rust

        status, missing, compared = collections.Counter(), collections.Counter(), 0
        with concurrent.futures.ThreadPoolExecutor() as pool:
            for (blood, blood_state), (rust, rust_state) in pool.map(compare, names):
                status[f"blood {blood_state} | rust {rust_state}"] += 1
                if blood is not None and rust is not None:
                    compared += 1
                    missing.update(op for op in rust if op not in blood)
    for state, count in status.most_common():
        print(f"{count:6} {state}")
    print(f"opcodes Rust emits and Blood does not, by module ({compared} compared):")
    for op, count in missing.most_common(40):
        print(f"{count:6} op {op}")


if __name__ == "__main__":
    main()
