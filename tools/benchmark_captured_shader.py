#!/usr/bin/env python3
"""Compare one real captured shader across two frozen producers on igor-server.

The request's source, ABI, optimisation policy and exact specialisation stay
unchanged. Only the compiler identity is retargeted. Each side uses the normal
leased, memory-bounded cold worker and an empty private artifact cache. The
combined measured work is bounded to 60 seconds. This does not measure a game
load, GPU driver compilation or rendering correctness.
"""
import argparse
from collections import Counter
import ctypes
import ctypes.util
import hashlib
import json
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True

from benchmark_cold_transport import HEX, TARGET, copy_closure, digest, validate
import server_cold as cold
import server_preparation as preparation
import server_preparation_setup as setup
import server_preparation_transport as transport


def structure(path):
    """Read size/CFG metadata only after the complete Rust artifact validation."""
    record = path.read_bytes()
    if record[:8] != b"TKNSPV01" or hashlib.sha256(record[:-32]).digest() != record[-32:]:
        raise ValueError("validated artifact changed before structure inspection")
    size = int.from_bytes(record[40:48], "little")
    if not 41 <= size <= 64 * 1024 * 1024:
        raise ValueError("invalid artifact structure extent")
    library = ctypes.CDLL(ctypes.util.find_library("zstd"))
    library.ZSTD_decompress.argtypes = [ctypes.c_void_p, ctypes.c_size_t,
                                      ctypes.c_void_p, ctypes.c_size_t]
    library.ZSTD_decompress.restype = ctypes.c_size_t
    output = ctypes.create_string_buffer(size)
    compressed = record[48:-32]
    if library.ZSTD_decompress(output, size, compressed, len(compressed)) != size:
        raise ValueError("artifact structure decompression failed")
    payload = output.raw
    count = int.from_bytes(payload[37:41], "little")
    end = 41 + count * 4
    # Artifact's Interface begins with the one-byte ControlFlow codec tag.
    # The Rust loader has already validated the complete artifact. Decode this
    # exact enum again before separating it from every remaining interface and
    # ProgramInfo byte for the explicitly requested representation comparison.
    control_flows = ("Structured", "BlockDispatch", "InstructionDispatch")
    if end >= len(payload) or payload[end] >= len(control_flows):
        raise ValueError("artifact structure control-flow tag")
    words = struct.unpack("<" + str(count) + "I", payload[41:end])
    if len(words) < 5 or words[0] != 0x07230203:
        raise ValueError("artifact structure SPIR-V header")
    instructions, word_totals, phi_widths, functions = Counter(), Counter(), Counter(), []
    at = 5
    while at < len(words):
        length, opcode = words[at] >> 16, words[at] & 65535
        if length == 0 or at + length > len(words):
            raise ValueError("artifact structure instruction extent")
        instructions[opcode] += 1
        word_totals[opcode] += length
        if opcode == 54:
            functions.append(dict(id=words[at + 2], control=words[at + 3]))
        if opcode == 245:
            phi_widths[(length - 3) // 2] += 1
        at += length
    return dict(abi=int.from_bytes(payload[32:36], "little"), stage=payload[36],
                control_flow=control_flows[payload[end]],
                interface_and_program_sha256=hashlib.sha256(payload[end:]).hexdigest(),
                interface_and_program_without_control_flow_sha256=
                hashlib.sha256(payload[end + 1:]).hexdigest(),
                words=count, instructions=dict(instructions), word_totals=dict(word_totals),
                phi_widths=dict(phi_widths), functions=functions)


def captured_inputs(args, output, producer):
    source = output / "native-source"
    source.mkdir()
    original = args.request_tsv.read_text()
    request_path = output / "request.tsv"
    request_path.write_text("\n".join(
        "source_root\t" + str(source) if line.startswith("source_root\t") else line
        for line in original.splitlines()) + "\n")
    request, _ = transport.parse_request(request_path, None)
    compiler = subprocess.check_output(
        [str(producer), "--compiler-id"], text=True, timeout=5).strip()
    if not HEX.fullmatch(compiler):
        raise ValueError("invalid frozen producer compiler identity")
    record = (args.source_root / "native-cold-requests" /
              (args.token + ".request")).read_bytes()
    job = dict(token=args.token, code_bytes=args.code_bytes,
               attempts=[dict(source=record[77:109].hex())])
    files = copy_closure(args.source_root, source, job, request, transport)
    # The typed Rust loader independently authenticates the retargeted record.
    retargeted = record[:8] + compiler.encode() + record[72:]
    token = hashlib.sha256(retargeted).hexdigest()
    old_name = f"native-cold-requests/{args.token}.request"
    new_name = f"native-cold-requests/{token}.request"
    if old_name != new_name:
        (source / old_name).unlink()
    (source / new_name).write_bytes(retargeted)
    files = [new_name if name == old_name else name for name in files]
    job["token"] = token
    request["compiler"] = compiler
    request_path.write_text("\n".join(
        "compiler\t" + compiler if line.startswith("compiler\t") else line
        for line in request_path.read_text().splitlines()) + "\n")
    target = [request[key] for key in TARGET]
    manifest = f"root\t{source}\nargs\t" + "\t".join(target)
    manifest += f"\nbytes\t{args.code_bytes}\n"
    manifest += "".join(f"file\t{name}\n" for name in files)
    staged = output / "pending-live-cold"
    staged.mkdir()
    path = staged / (token + ".request")
    path.write_text(manifest)
    cold.parse(path, source)
    identity = dict(captured_token=args.token, token=token, compiler=compiler,
                    source=record[77:109].hex(),
                    source_abi_specialisation_sha256=hashlib.sha256(record[72:]).hexdigest(),
                    source_files_sha256={name: digest(source / name) for name in files
                                         if not name.startswith("native-cold-requests/")})
    return source, request, target, job, identity


def one(args, label, producer, remaining_ms):
    output = args.out / label
    output.mkdir()
    source, request, target, job, identity = captured_inputs(args, output, producer)
    report = dict(ok=False, label=label, producer_sha256=digest(producer),
                  target=target, optimize=request["optimize"], **identity)
    session = preparation.Session(args.tools_root, output, args.server, request["compiler"])
    timer = None
    try:
        setup_at = time.monotonic()
        session.directory.mkdir()
        session.source_root = source
        session.remote_root = str(args.out / "remote")
        session.remote = f"{session.remote_root}/{request['compiler']}/runs/{session.token}"
        session.remote_cache = session.remote + "/cache"
        session.ssh(transport.remote_command(["python3", "-c",
                    "import socket; assert socket.gethostname().split('.')[0] == 'igor-server'"]))
        session.ssh("mkdir -p " + transport.remote_command([session.remote_cache + "/native-source"]))
        for name, destination in (("server_preparation_remote.py", "helper.py"),
                                  ("cpu_envelope.py", "cpu_envelope.py"),
                                  ("server_cold_remote.py", "cold.py"),
                                  ("server_cold_budget.py", "server_cold_budget.py")):
            setup.mirror(session, [str(args.tools_root / "tools" / name),
                                  args.server + ":" + session.remote + "/" + destination])
        setup.mirror(session, ["-p", str(producer),
                              args.server + ":" + session.remote + "/prepare-shaders"])
        session._acquire_lease()
        shutil.copyfile(output / "request.tsv", session.directory / "request.tsv")
        report["setup_ms"] = round((time.monotonic() - setup_at) * 1000, 3)

        def serve():
            try:
                cold.serve(session, request)
            except preparation.Cancelled:
                pass
            except Exception as error:
                session.error = error

        worker = threading.Thread(target=serve, name="captured-shader")
        live = session.directory / "live-cold"
        budget = min(30, remaining_ms / 1000)
        if budget <= 0:
            raise TimeoutError("captured pair exhausted its 60 second budget")
        timer = threading.Timer(budget, session.stop.set)
        started = time.monotonic()
        timer.start()
        (output / "pending-live-cold").rename(live)
        worker.start()
        session.thread = worker
        outcome = live / (job["token"] + ".outcome")
        while not outcome.exists():
            session.poll()
            session._check()
            session.stop.wait(0.005)
        parts = outcome.read_text().strip().split("\t")
        if len(parts) != 2 or parts[0] != "artifact" or not HEX.fullmatch(parts[1]):
            raise RuntimeError("captured request failed: " + outcome.read_text().strip())
        report["elapsed_ms"] = round((time.monotonic() - started) * 1000, 3)
        results = {job["token"]: dict(fingerprint=parts[1])}
        while session.progress.get("live_completed") != 1:
            session._check()
            session.stop.wait(0.005)
        validation_at = time.monotonic()
        validate(session, session.remote + "/prepare-shaders", target,
                 request, [job], results, transport)
        report["validation_ms"] = round((time.monotonic() - validation_at) * 1000, 3)
        diagnostics = (live / (job["token"] + ".err")).read_text()
        (output / "compile.err").write_text(diagnostics)
        (output / "validation.err").write_text(
            (session.directory / (job["token"] + ".validation.err")).read_text())
        if diagnostics.count("native.artifact_compile begin") != 1:
            raise ValueError("captured request did not compile exactly once")
        timing = re.findall(r"native.artifact_compile end .*?success=true elapsed_ms=(\d+)", diagnostics)
        stats = re.findall(r"native optimizer: optimized=1 input_bytes=(\d+) output_bytes=(\d+) "
                           r"accumulated_cpu_wall_ms=(\d+).*?input_and_output_validated=true", diagnostics)
        if len(timing) != 1 or len(stats) != 1:
            raise ValueError("missing validated compiler/optimizer evidence")
        words_in, words_out, optimizer_ms = map(int, stats[0])
        report.update(compile_ms=int(timing[0]), optimizer_ms=optimizer_ms,
                      input_spirv_words=words_in // 4, output_spirv_words=words_out // 4,
                      artifact=results[job["token"]], validated=True, ok=True)
        report["structure"] = structure(source / "native-artifacts" /
                                        (report["artifact"]["key"] + ".spv-cache"))
        session.completed = True
    except BaseException as error:
        report["error"] = f"{type(error).__name__}: {error}"
    finally:
        if timer:
            timer.cancel()
        try:
            session.close()
        except Exception as error:
            report.update(ok=False, error=f"transport cleanup failed: {error}")
        if session.error is not None:
            report.update(ok=False, error=str(session.error))
        (output / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    if not report["ok"]:
        raise RuntimeError(f"{label} failed; see {output / 'result.json'}")
    return report


def run(args):
    if socket.gethostname().split(".")[0] != "igor-server":
        raise ValueError("captured compiler comparison must run on igor-server")
    if not HEX.fullmatch(args.token) or args.code_bytes <= 0:
        raise ValueError("invalid actual captured request")
    for field in ("tools_root", "source_root", "baseline", "candidate", "out", "request_tsv"):
        setattr(args, field, getattr(args, field).resolve())
    if args.source_root.is_relative_to(args.out) or args.out.is_relative_to(args.source_root):
        raise ValueError("private comparison output must be separate from the durable source cache")
    args.out.mkdir(parents=True, exist_ok=False)
    report = dict(ok=False, source_run=args.source_run, request_sha256=digest(args.request_tsv),
                  allow_control_flow_change=args.allow_control_flow_change,
                  scope="one captured cold shader via server SSH loopback; no GPU or game timing")
    try:
        if args.reuse_pair:
            previous = json.loads(args.reuse_pair.read_text())
            if (not previous["ok"] or previous["request_sha256"] != report["request_sha256"]
                    or previous["baseline"]["producer_sha256"] != digest(args.baseline)):
                raise ValueError("reused baseline must be the same validated capture and producer")
            baseline = previous["baseline"]
            spent = previous.get("measured_ms", sum(
                previous[mode]["elapsed_ms"] + previous[mode]["validation_ms"]
                for mode in ("baseline", "candidate")))
            report["reused_pair_sha256"] = digest(args.reuse_pair)
            if ("structure" not in baseline or
                    (args.allow_control_flow_change and "control_flow" not in baseline["structure"])):
                baseline["structure"] = structure(args.reuse_pair.parent / "baseline" /
                    "native-source/native-artifacts" / (baseline["artifact"]["key"] + ".spv-cache"))
        else:
            baseline = one(args, "baseline", args.baseline, 60000)
            spent = baseline["elapsed_ms"] + baseline["validation_ms"]
        remaining = 60000 - spent
        candidate = one(args, "candidate", args.candidate, remaining)
        for key in ("captured_token", "source", "source_abi_specialisation_sha256",
                    "source_files_sha256", "target", "optimize"):
            if baseline[key] != candidate[key]:
                raise ValueError("comparison changed captured workload: " + key)
        interface_key = ("interface_and_program_without_control_flow_sha256"
                         if args.allow_control_flow_change else "interface_and_program_sha256")
        for key in ("abi", "stage", interface_key):
            if baseline["structure"][key] != candidate["structure"][key]:
                raise ValueError("comparison changed the serialized artifact interface: " + key)
        report.update(ok=True, baseline=baseline, candidate=candidate,
                      measured_ms=spent + candidate["elapsed_ms"] + candidate["validation_ms"],
                      compile_speedup=baseline["compile_ms"] / max(1, candidate["compile_ms"]),
                      output_words_reduction=1 - candidate["output_spirv_words"] / baseline["output_spirv_words"])
    except BaseException as error:
        report["error"] = f"{type(error).__name__}: {error}"
    (args.out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("tools-root", "source-root", "baseline", "candidate", "request-tsv", "out"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--source-run", required=True)
    parser.add_argument("--token", required=True)
    parser.add_argument("--code-bytes", type=int, required=True)
    parser.add_argument("--allow-control-flow-change", action="store_true",
                        help="allow only the validated ControlFlow enum to differ; compare all other interface/program bytes")
    parser.add_argument("--reuse-pair", type=Path,
                        help="reuse the validated baseline and remaining budget of this pair")
    parser.add_argument("--server", default="server")
    sys.exit(run(parser.parse_args()))
