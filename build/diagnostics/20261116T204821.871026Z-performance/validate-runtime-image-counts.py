#!/usr/bin/env python3
"""Validate one captured occupancy transition through the production compiler.

Invoke only after the coordinator builds the frozen runtime-array series. This
does no Vulkan work and makes no rendering or game-load claim. Two fresh CPU
compiles and one warm reuse share a 60-second ceiling. The source and every live
count come from the two named actual requests; only compiler, observed execution
device facts and the explicit new runtime-array mode change.
"""
import argparse
import copy
import ctypes
import ctypes.util
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import signal
import struct
import subprocess
import sys
import time

sys.dont_write_bytecode = True
SOURCE = "7e3de7d9aedd734f2954e0d81562487bf4288138f84094b8de17b1f3b247e81f"
COLD = "d4d622c6f1029c55d2def219937f760f4e7cefe1bb67b90c642137baa817408f"
PRIOR = "06b28fb270de0613d61f433c0c645e51ab18e043724d61d2daebc2d6d768cb27"
OLD_COMPILER = "4c4e5af11b1232b69ac71cc78da7e3590e216595a2ef2a7d557ae273417f6532"
OLD_KEYS = ("f605b0dc0e8045c8132d8e9f9286f65aeae1293d316574097b5e4de4cc645dc3",
            "8f0e99f567ac2f674b0d16d3ad4b5dff0cb40eb00888470f0f901a67bdff6d3a")
JOB_BYTES = 1_073_741_824
ADDRESS_BYTES = 939_524_096
HEX = re.compile(r"[0-9a-f]{64}\Z")
ROOT = None

class Reader:
    def __init__(self, b):
        self.b, self.i = b, 0

    def raw(self, n):
        assert self.i + n <= len(self.b), ('truncated', self.i, n, len(self.b))
        b = self.b[self.i:self.i + n]
        self.i += n
        return b

    def u8(self):
        return self.raw(1)[0]

    def u32(self):
        return struct.unpack('<I', self.raw(4))[0]

    def vec(self, get):
        n = self.u32()
        assert n <= len(self.b)
        return [get() for _ in range(n)]

    def option(self, get):
        b = self.u8()
        assert b in (0, 1)
        return get() if b else None

    def image(self):
        return [self.u32(), self.u32(), *self.raw(6), self.u32(), self.u32(),
                self.vec(self.u32), list(self.raw(4))]

    def sampler(self):
        return [self.u32(), self.u32(), self.vec(lambda: list(self.raw(3)))]

    def io(self):
        return [self.u32(), *self.raw(4)]

    def spec(self):
        d = {'flags': list(self.raw(3)), 'images': self.vec(self.image),
             'samplers': self.vec(self.sampler), 'inputs': self.vec(self.io),
             'outputs': self.vec(self.u8), 'subgroup': self.u32(),
             'geometry': self.option(self.u8), 'patch': self.u32(),
             'tess': self.option(lambda: list(self.raw(4))), 'float': list(self.raw(2))}
        assert self.i == len(self.b), ('trailing', self.i, len(self.b))
        return d


def u32(v):
    return struct.pack('<I', v)


def vector(values, encode):
    return u32(len(values)) + b''.join(encode(v) for v in values)


def encode(d):
    def image(v):
        return (u32(v[0]) + u32(v[1]) + bytes(v[2:8]) + u32(v[8]) + u32(v[9])
                + vector(v[10], u32) + bytes(v[11]))
    def sampler(v):
        return u32(v[0]) + u32(v[1]) + vector(v[2], bytes)
    def option(v, enc):
        return b'\0' if v is None else b'\1' + enc(v)
    return (bytes(d['flags']) + vector(d['images'], image)
            + vector(d['samplers'], sampler)
            + vector(d['inputs'], lambda v: u32(v[0]) + bytes(v[1:]))
            + vector(d['outputs'], lambda v: bytes([v])) + u32(d['subgroup'])
            + option(d['geometry'], lambda v: bytes([v])) + u32(d['patch'])
            + option(d['tess'], bytes) + bytes(d['float']))


INFO = {}


def info(source):
    if source in INFO:
        return INFO[source]
    link = (ROOT / 'native-direct' / (source + '.origin')).read_bytes()
    assert len(link) == 136 and link[:8] == b'TKNDIR02'
    assert link[8:40].hex() == source and hashlib.sha256(link[:104]).digest() == link[104:]
    b = (ROOT / 'originals' / (link[40:72].hex() + '.source')).read_bytes()
    assert b[:8] == b'TKNOR001' and hashlib.sha256(b[:-32]).digest() == b[-32:]
    cn, sn, tn = struct.unpack_from('<QQQ', b, 40)
    assert len(b) == 72 + cn + sn + tn + 32
    control, code = b[72:72 + cn], b[72 + cn:72 + cn + sn]
    h = struct.unpack_from('<I', code)[0]
    native = control[0x56]
    graphics = h & 31 in (1, 2) and (h >> 5) & 31 == 4
    stage = native if native in (6, 7) else ((h >> 10) & 15) - 1 if graphics else 5
    mask = struct.unpack_from('<I', code, 72)[0] if stage == 4 else 0
    INFO[source] = stage, mask
    return stage, mask


def canonical(source, spec):
    d = copy.deepcopy(spec)
    stage, mask = info(source)
    for v in d['images']:
        if v[2] == 0 and v[3] != 4:
            v[8] = 0
    if stage != 4:
        d['outputs'] = []
    for v in d['samplers']:
        if len(v[2]) == v[1] and all(x in (1, 3, 5, 6, 7) for modes in v[2] for x in modes):
            v[2] = [[7, 7, 7] for _ in range(v[1])]
    default = lambda v: v[2] == 0 and v[3] == 0
    unique = (any(default(v) for v in d['inputs'])
              and len({(v[0] & 255, v[1]) for v in d['inputs']}) == len(d['inputs']))
    if unique:
        d['inputs'] = [v for v in d['inputs'] if not default(v)]
    for v in d['inputs']:
        v[4] = 0
    if stage == 4:
        d['outputs'] = [v if at < 8 and (mask >> (at * 4)) & 15 else 0
                        for at, v in enumerate(d['outputs'])]
        while d['outputs'] and d['outputs'][-1] == 0:
            d['outputs'].pop()
    return d



def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_record(path, token):
    b = path.read_bytes()
    if len(b) > 1024 * 1024 or hashlib.sha256(b).hexdigest() != token:
        raise ValueError("captured request identity/size changed")
    return b


def canonical_runtime(spec):
    result = canonical(SOURCE, spec)
    for image in result["images"]:
        if image[2] == 0 and image[3] != 4 and image[1] > 1:
            image[1] = 0xffffffff
    return encode(result) + b"\1"


def key(compiler, spec, runtime):
    serialized = canonical_runtime(spec) if runtime else encode(canonical(SOURCE, spec))
    return hashlib.sha256(b"TKNSPV01" + compiler.encode() + b"\1"
                          + u32(1) + bytes.fromhex(SOURCE) + serialized).hexdigest()


def envelope():
    group = next(line[3:] for line in Path("/proc/self/cgroup").read_text().splitlines()
                 if line.startswith("0::"))
    if not re.search(r"/zelda_cpu-shader[0-9a-f]{32}\.slice/", group):
        raise ValueError("run inside a fresh owned zelda_cpu shader child scope")
    current = Path("/sys/fs/cgroup") / group.lstrip("/")
    if int((current / "memory.max").read_text()) != JOB_BYTES:
        raise ValueError("owned validation scope must have MemoryMax=1073741824")
    import cpu_envelope
    cpu_envelope.configure_parent()
    mem = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
    available = int(mem["MemAvailable"].split()[0]) * 1024
    parent = current.parent
    while parent.is_relative_to("/sys/fs/cgroup"):
        for name in ("memory.max", "memory.high"):
            path = parent / name
            if path.exists() and path.read_text().strip() != "max":
                available = min(available, int(path.read_text()) -
                                int((parent / "memory.current").read_text()))
        if parent == Path("/sys/fs/cgroup"):
            break
        parent = parent.parent
    if available < JOB_BYTES + 2 * 1024 ** 3:
        raise ValueError("captured whole-job credit lacks physical headroom")
    return current, dict(cgroup=group, whole_job_bytes=JOB_BYTES,
                         address_bytes=ADDRESS_BYTES, available_bytes=available)


def run_child(command, output, label, env, deadline):
    def limits():
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_AS, (ADDRESS_BYTES, ADDRESS_BYTES))
    started = time.monotonic()
    remaining = deadline - started
    if remaining <= 0:
        raise TimeoutError("60-second validation budget exhausted")
    stdout, stderr = output / (label + ".out"), output / (label + ".err")
    with stdout.open("xb") as out, stderr.open("xb") as err:
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=out,
                                 stderr=err, env=env, start_new_session=True,
                                 preexec_fn=limits)
        try:
            child.wait(timeout=remaining)
        finally:
            # Reap the entire owned group, including optimizer children on failure.
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait()
    if child.returncode:
        raise RuntimeError(f"{label} exited {child.returncode}; see {stderr}")
    if stdout.stat().st_size > 128 * 1024 or stderr.stat().st_size > 4 * 1024 * 1024:
        raise ValueError("unexpectedly large bounded compiler output")
    return stdout.read_text(), stderr.read_text(), round((time.monotonic() - started) * 1000, 3)


def artifact(path, expected, output):
    record = path.read_bytes()
    if (len(record) > 64 * 1024 * 1024 or record[:8] != b"TKNSPV01"
            or record[8:40].hex() != expected
            or hashlib.sha256(record[:-32]).digest() != record[-32:]):
        raise ValueError("typed-validated artifact changed")
    size = int.from_bytes(record[40:48], "little")
    if not 41 <= size <= 64 * 1024 * 1024:
        raise ValueError("artifact payload extent")
    library = ctypes.CDLL(ctypes.util.find_library("zstd"))
    library.ZSTD_decompress.argtypes = [ctypes.c_void_p, ctypes.c_size_t,
                                       ctypes.c_void_p, ctypes.c_size_t]
    library.ZSTD_decompress.restype = ctypes.c_size_t
    decoded = ctypes.create_string_buffer(size)
    compressed = record[48:-32]
    if library.ZSTD_decompress(decoded, size, compressed, len(compressed)) != size:
        raise ValueError("artifact payload decompression")
    payload = decoded.raw
    abi, stage, count = int.from_bytes(payload[32:36], "little"), payload[36], int.from_bytes(payload[37:41], "little")
    if abi != 1 or stage != 4 or 41 + count * 4 > size:
        raise ValueError("artifact stage/ABI/SPIR-V extent")
    spirv = payload[41:41 + count * 4]
    fingerprint = hashlib.sha256(spirv + u32(abi) + u32(stage)).hexdigest()
    if fingerprint != payload[:32].hex():
        raise ValueError("artifact SPIR-V fingerprint")
    output.write_bytes(spirv)
    words = struct.unpack("<" + str(count) + "I", spirv)
    if words[:1] != (0x07230203,):
        raise ValueError("SPIR-V header")
    at, capabilities, arrays, pointers, variables, bindings = 5, set(), set(), {}, {}, {}
    while at < len(words):
        length, opcode = words[at] >> 16, words[at] & 65535
        if length == 0 or at + length > len(words):
            raise ValueError("SPIR-V instruction extent")
        args = words[at + 1:at + length]
        if opcode == 17:
            capabilities.add(args[0])
        elif opcode == 29:
            arrays.add(args[0])
        elif opcode == 32:
            pointers[args[0]] = args[1:]
        elif opcode == 59:
            variables[args[1]] = (args[0], args[2])
        elif opcode == 71 and args[1] == 33:
            bindings[args[0]] = args[2]
        at += length
    dynamic = sorted(bindings[var] for var, (pointer, storage) in variables.items()
                     if var in bindings and storage == 0 and pointers.get(pointer, (None,))[0] == 0
                     and pointers[pointer][1] in arrays)
    if 5302 not in capabilities or dynamic != [1024, 1025, 1026, 1027, 1028]:
        raise ValueError(f"emitted runtime sampled-array bindings differ: {dynamic}")
    return dict(key=expected, fingerprint=fingerprint, artifact_sha256=digest(path),
                spirv_sha256=hashlib.sha256(spirv).hexdigest(), words=count,
                runtime_bindings=dynamic, capabilities=sorted(capabilities))


def run(args, report):
    global ROOT
    ROOT = args.source_root.resolve()
    tools = args.tools_root.resolve() / "tools"
    sys.path.insert(0, str(tools))
    import benchmark_cold_transport as transport_benchmark
    import server_preparation_transport as transport
    group, report["envelope"] = envelope()
    report["scope_files"] = {name: str(group / name) for name in ("memory.peak", "memory.events")}
    env = os.environ.copy()
    env.pop("ZELDA_NATIVE_PREP_STREAM", None)
    env.update(ZELDA_NATIVE_SPIRV_OPTIMIZE="1", ZELDA_NATIVE_COMPILER_BUDGET=str(ADDRESS_BYTES))
    deadline = time.monotonic() + 60
    producer = args.producer.resolve()
    compiler = run_child([str(producer), "--compiler-id"], args.out, "compiler-id", env, deadline)[0].strip()
    if not HEX.fullmatch(compiler) or compiler == OLD_COMPILER:
        raise ValueError("producer is not the new frozen compiler identity")
    report.update(producer=str(producer), producer_sha256=digest(producer), compiler=compiler,
                  tools_revision=subprocess.check_output(["git", "-C", str(args.tools_root),
                                                          "rev-parse", "HEAD"], text=True).strip())
    cold = read_record(ROOT / "native-cold-requests" / (COLD + ".request"), COLD)
    prior = read_record(ROOT / "native-graphics-requests" / (PRIOR + ".request"), PRIOR)
    if (cold[:8] != b"TKNJOB01" or cold[8:72].decode() != OLD_COMPILER
            or cold[72:77] != u32(1) + b"\1" or cold[77:109].hex() != SOURCE
            or prior[:8] != b"TKNGFX02" or prior[8:12] != u32(1) or prior[12:44].hex() != SOURCE):
        raise ValueError("selected real request header changed")
    old, new = Reader(prior[44:] + b"\0").spec(), Reader(cold[109:]).spec()
    if encode(new) != cold[109:] or encode(old) != prior[44:] + b"\0" or info(SOURCE)[0] != 4:
        raise ValueError("request codec/source stage mismatch")
    report["captured_inputs"] = dict(cold=COLD, prior=PRIOR, source=SOURCE, compiler=OLD_COMPILER,
                                     cold_spec=new, prior_spec=copy.deepcopy(old))
    metadata = json.loads((args.run / "run.json").read_text())
    report.update(capture_metadata_sha256=digest(args.run / "run.json"),
                  capture_executable=metadata["executable"], capture_revision=metadata.get("revision"))
    old["flags"], old["float"], old["subgroup"] = new["flags"].copy(), new["float"].copy(), new["subgroup"]
    if new["flags"] != [0, 1, 1] or new["float"] != [1, 1] or new["subgroup"] != 32:
        raise ValueError("captured execution target changed")
    evidence = []
    with (args.run / "game.err").open(errors="replace") as stream:
        for line_number, line in enumerate(stream, 1):
            if ((line_number < 1000 and ("sampled-image descriptor arrays" in line
                                        or "graphics artifact preparation start" in line))
                    or COLD in line and ("cold pending" in line or "isolated begin" in line)):
                evidence.append(dict(line=line_number, text=line.rstrip()))
    capacity = next(int(re.search(r"sampled_capacity_limit=(\d+)", item["text"])[1])
                    for item in evidence if "sampled_capacity_limit=" in item["text"])
    if capacity != 8388606 or not any("sampled-image descriptor arrays enabled=true" in i["text"] for i in evidence):
        raise ValueError("captured selected device route changed")
    padded = copy.deepcopy(old)
    for image in padded["images"]:
        image[1] = 1 << (image[1] - 1).bit_length()
    if (key(OLD_COMPILER, padded, False), key(OLD_COMPILER, new, False)) != OLD_KEYS:
        raise ValueError("actual old prepared keys changed")
    if canonical_runtime(old) != canonical_runtime(new):
        raise ValueError("actual requests differ beyond runtime occupancy/native sampler policy")
    expected = key(compiler, old, True)
    report.update(selected_device=dict(subgroup=32, dynamic_offsets=True, cooperative_matrix=True,
                                      preserved_float16=True, denorm_flush_32=True, fault_capture=False,
                                      sampled_capacity_limit=capacity, runtime_sampled_images=True),
                  captured_lines=evidence, new_canonical_key=expected,
                  old_prepared_counts=[v[1] for v in padded["images"]],
                  new_abi_actual_counts=[[v[1] for v in spec["images"]] for spec in (old, new)],
                  old_artifacts={value: digest(ROOT / "native-artifacts" / (value + ".spv-cache"))
                                 for value in OLD_KEYS})
    copies, tokens = [], []
    for label in ("shared", "independent"):
        destination = args.out / label
        destination.mkdir()
        names = transport_benchmark.copy_closure(
            ROOT, destination, dict(token=COLD, code_bytes=9728, attempts=[dict(source=SOURCE)]),
            dict(compiler=OLD_COMPILER, optimize="1"), transport)
        copies.append(destination)
        report.setdefault("source_files_sha256", {}).update({
            name: digest(destination / name) for name in names if not name.startswith("native-cold-requests/")})
        for spec in (old, new):
            data = b"TKNJOB01" + compiler.encode() + u32(1) + b"\1" + bytes.fromhex(SOURCE) + encode(spec) + b"\1"
            token = hashlib.sha256(data).hexdigest()
            (destination / "native-cold-requests" / (token + ".request")).write_bytes(data)
            if len(copies) == 1:
                tokens.append(token)
    report["new_exact_tokens"] = tokens
    report["results"] = []
    for label, directory, token, fresh in (("prior-fresh", copies[0], tokens[0], True),
                                           ("cold-reuse", copies[0], tokens[1], False),
                                           ("cold-fresh", copies[1], tokens[1], True)):
        command = [str(producer), "--native-preparation-job", str(directory), "exact-record",
                   token, "32", "1", "1", "1", "1", "-"]
        out, err, elapsed = run_child(command, args.out, label, env, deadline)
        reply = out.strip().split("\t")
        if (len(reply) != 3 or reply[0] != "artifact" or not HEX.fullmatch(reply[1])
                or reply[2] != expected or err.count("native.artifact_compile begin") != int(fresh)
                or "artifact rejected" in err
                or fresh and "input_and_output_validated=true" not in err):
            raise ValueError(f"{label} lacks exact compile/cache validation evidence")
        spirv = args.out / (label + ".spv")
        result = artifact(directory / "native-artifacts" / (expected + ".spv-cache"), expected, spirv)
        if result["fingerprint"] != reply[1]:
            raise ValueError("typed compiler reply differs from extracted SPIR-V")
        if fresh:
            run_child([args.spirv_val, "--target-env", "vulkan1.4", str(spirv)],
                      args.out, label + "-spirv-val", env, deadline)
        report["results"].append(dict(label=label, fresh=fresh, elapsed_ms=elapsed, **result))
    if len({(result["fingerprint"], result["artifact_sha256"]) for result in report["results"]}) != 1:
        raise ValueError("independent real occupancies emitted different complete artifacts")
    report.update(ok=True, elapsed_ms=round((time.monotonic() - (deadline - 60)) * 1000, 3),
                  claim="CPU compiler equivalence and typed cache reuse only; GPU execution untested")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("tools-root", "producer", "source-root", "run", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--spirv-val", default="spirv-val")
    args = parser.parse_args()
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    report = dict(version=1, ok=False, source_run=str(args.run.resolve()),
                  script_sha256=digest(Path(__file__)))
    try:
        run(args, report)
    except BaseException as error:
        report["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        report["memory"] = {name: Path(path).read_text() if Path(path).exists() else None
                            for name, path in report.get("scope_files", {}).items()}
        (args.out / "result.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
