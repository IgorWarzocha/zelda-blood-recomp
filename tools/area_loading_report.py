#!/usr/bin/env python3
"""Join one real run's loading dependencies to its explicit, read-only profile.

No compiler, game, driver or source decoder is launched. Cache envelopes and
exact serialized request identities are evidence, not typed artifact validation,
driver installation, scene recognition or whole-area readiness.
"""
import argparse
from collections import Counter, defaultdict
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import struct
import sys

from diagnostics._native_faults import CHUNK_BYTES, NativeFaultHeaders, print_faults


HEX = re.compile(r"[0-9a-f]{64}\Z")
LIMIT = 1024 * 1024
BOUNDARIES = [
    "Only this run's explicit log events establish CPU completion or owner installation.",
    "Cache files are a current snapshot; modification times do not prove startup ingestion.",
    "A candidate request or complete PSO recipe is an input, not a ready artifact or executable.",
    "typed=true means descriptor bindings are present; native-compute streaming also carries graphics.",
    "Worker elapsed_ms includes admission and scheduling; it is not isolated driver compile time.",
    "Same-source CPU jobs can have different specializations; no join is made from source alone.",
    "Executed fault headers exclude pending-source payloads; same-source/stage installation is not an exact executable join.",
    "Absent unmodified-request artifact keys do not exclude normalized code-equivalent products.",
    "Graphics envelopes join exact payload bytes across recorded schemas; no migration or normalization is inferred.",
    "Compute requests need not have retained graphics envelopes; isolated startup workers are not runtime misses.",
    "No scene is inferred; area/gameplay readiness remains unverified.",
]


def read(path, limit=LIMIT):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"file exceeds {limit} bytes: {path}")
    return data


def digest(data):
    return hashlib.sha256(data).digest()


def json_file(path):
    return json.loads(read(path)) if path.exists() else {}


def fields(text):
    values = dict(re.findall(r"\b([a-zA-Z_][a-zA-Z_0-9]*)=([^\s;,]+)", text))
    return {key: int(value) if value.isdecimal() and key not in ("token", "source", "key") else
            value == "true" if value in ("true", "false") else value
            for key, value in values.items()}


def excerpt(line, text):
    return dict(line=line, text=text[:700])


def event(line, text):
    return dict(line=line, values=fields(text))


def scan_log(path):
    cpu, artifacts, drivers, returned = {}, {}, {}, {}
    startup, progress, counts = {}, {}, Counter()
    faults = NativeFaultHeaders()
    before = path.stat()
    log_hash = hashlib.sha256()
    with path.open("rb") as stream:
        number = 0
        while raw := stream.readline(CHUNK_BYTES):
            number += 1
            faults.feed(raw, number)
            log_hash.update(raw)
            text = raw.decode(errors="replace").rstrip()
            if not raw.endswith(b"\n"):
                counts["long_line_prefixes"] += 1
                while raw and not raw.endswith(b"\n"):
                    raw = stream.readline(CHUNK_BYTES)
                    faults.feed(raw, number)
                    log_hash.update(raw)
            values = None
            for name, marker in (("compute", "startup request plan compute="),
                                 ("graphics_artifacts", "graphics artifact preparation complete"),
                                 ("graphics_pipelines", "retained graphics recipes="),
                                 ("finished", "pipeline preparation finished")):
                if marker in text:
                    startup[name] = dict(**excerpt(number, text), values=fields(text))
            for name, marker in (("compilation_suspend", "native compilation suspended"),
                                 ("lookahead", "native compile lookahead cursor="),
                                 ("event_wait", "(asynchronous CPU submission)"),
                                 ("hud", "hud.live:"),
                                 ("cancellation", "compiler admission cancelled"),
                                 ("physical_image_pressure", "physical image retirement yields="),
                                 ("protected_image_working_set", "prepared command working sets exceed"),
                                 ("cpu_visibility_failure", "native CPU fault broker failed:"),
                                 ("image_owner_failure", "image consumer native owner missing:")):
                if marker in text:
                    counts[name] += 1
                    progress[name] = dict(**excerpt(number, text), values=fields(text))
            if "complete native graphics recipe retained" in text:
                counts["complete_recipe_publications"] += 1
                counts["pending_interface_publications"] += "interface_pending=true" in text
            if "native CPU cold " in text or "native CPU isolated " in text:
                values = fields(text)
                token = str(values.get("token", ""))
                if HEX.fullmatch(token) and values.get("kind", "exact") == "exact":
                    row = cpu.setdefault(token, dict(token=token))
                    item = event(number, text)
                    if "cold pending" in text:
                        row["pending"] = item
                    elif "cold resumed" in text:
                        row["checked"] = item
                    elif "isolated begin" in text:
                        row["begin"] = item
                    elif "isolated end" in text:
                        match = re.search(r"status=(.*?) elapsed_ms=", text)
                        item["status"] = match[1] if match else "unknown"
                        row["end"] = item
            if "native.artifact_compile " in text:
                values = fields(text)
                if "job" in values:
                    row = artifacts.setdefault(str(values["job"]), dict(job=values["job"]))
                    row["begin" if "artifact_compile begin" in text else "end"] = event(number, text)
            match = re.search(r"nvn: (native lookahead driver|required native (compute|graphics)) (QUEUED|READY|FAILED) id=(\d+)", text)
            if match:
                identity = match[4]
                row = drivers.setdefault(identity, dict(id=int(identity), kind=match[2] or "unknown"))
                row[match[3].lower()] = event(number, text)
                row["lane"] = "required" if match[2] else "lookahead"
            if "native driver credit wait id=" in text:
                values = fields(text)
                row = drivers.setdefault(str(values["id"]), dict(id=values["id"], kind="unknown"))
                row["credit_wait"] = event(number, text)
            if "native-compute streaming compiler worker=" in text:
                values = fields(text)
                if "id" in values:
                    returned[str(values["id"])] = event(number, text)
            if "original Ampere graphics pipeline" in text:
                values = fields(text)
                if str(values.get("id")) in drivers:
                    row = drivers[str(values["id"])]
                    row["kind"] = "graphics"
                    if "pipeline ready" in text:
                        row["ready"] = event(number, text)
    for identity, row in drivers.items():
        if identity in returned:
            row["worker_return"] = returned[identity]
        row["status"] = ("owner_installed" if "ready" in row else
                         "owner_observed_failure" if "failed" in row else
                         "worker_returned_success_without_install_receipt" if row.get("worker_return", {}).get("values", {}).get("success") else
                         "worker_returned_error" if "worker_return" in row else "unresolved_in_log")
    for row in cpu.values():
        row["status"] = ("exact_artifact_checked" if "checked" in row else
                         "worker_returned_success_without_check_receipt" if row.get("end", {}).get("status") == "exit status: 0" else
                         "worker_returned_error" if "end" in row else "unresolved_in_log")
    finished = startup.get("finished", {}).get("line")
    for row in cpu.values():
        row["scope"] = ("required_runtime_request" if "pending" in row else
                        "startup_preparation_worker" if finished and
                        row.get("begin", {}).get("line", finished + 1) <= finished else
                        "unclassified_worker")
    after = path.stat()
    counts["executed_native_coherence_fault"] = faults.header_count
    return dict(startup=startup, last_progress=progress, event_counts=dict(counts),
                executed_native_coherence_faults=faults.report(),
                cpu_requests=list(cpu.values()), cpu_artifact_jobs=list(artifacts.values()),
                driver_jobs=list(drivers.values()), log=dict(path=str(path), lines=number,
                bytes=after.st_size, mtime_ns=after.st_mtime_ns, sha256=log_hash.hexdigest(), changed_during_read=(before.st_size, before.st_mtime_ns) !=
                (after.st_size, after.st_mtime_ns)))


def cache_record(path, kind, expected=None):
    if not path.exists():
        return dict(status="absent_at_snapshot", path=str(path)), None
    try:
        data = read(path, 64 * LIMIT if kind == "artifact" else LIMIT)
        if kind == "artifact":
            valid = (len(data) >= 80 and data[:8] == b"TKNSPV01" and
                     data[8:40].hex() == path.stem and digest(data[:-32]) == data[-32:])
        else:
            valid = digest(data).hex() == path.stem and data == expected
        if not valid:
            raise ValueError("record envelope/identity mismatch")
        return dict(status="envelope_checked_at_snapshot", path=str(path), bytes=len(data),
                    mtime_ns=path.stat().st_mtime_ns), data
    except (OSError, ValueError) as error:
        return dict(status="invalid_or_unreadable", path=str(path), error=str(error)), None


def mtime_relation(value, report):
    if value < report["manifest_mtime_ns"]:
        return "before_run_manifest"
    return "within_captured_log_times" if value <= report["log"]["mtime_ns"] else "after_captured_log"


def cache_times(value, report):
    if isinstance(value, dict):
        if "mtime_ns" in value:
            value["mtime_relative_to_run"] = mtime_relation(value["mtime_ns"], report)
        for child in list(value.values()):
            cache_times(child, report)
    elif isinstance(value, list):
        for child in value:
            cache_times(child, report)


def graphics_inventory(root):
    """Index recorded envelopes by exact payload, without interpreting any codec."""
    records, counts, errors = defaultdict(list), Counter(), []
    magics = (b"TKNGFX01", b"TKNGFX02", b"TKNGFX03", b"TKNGFX04")
    for path in sorted((root / "native-graphics-requests").glob("*.request")):
        try:
            data = read(path)
            if len(data) < 44 or data[:8] not in magics or digest(data).hex() != path.stem:
                raise ValueError("graphics request envelope/identity mismatch")
            magic = data[:8].decode()
            counts[magic] += 1
            record = dict(status="envelope_checked_at_snapshot", path=str(path),
                          key=path.stem, magic=magic, bytes=len(data),
                          mtime_ns=path.stat().st_mtime_ns)
            payload = data[8:]
            records[digest(payload)].append((payload, record))
        except (OSError, ValueError) as error:
            errors.append(dict(path=str(path), error=str(error)))
    return records, dict(magic_counts=dict(counts), invalid_records=errors,
                         validation="envelope and exact serialized payload only")


def join_cache(report, root, compiler):
    request_keys, sources = {}, set()
    graphics, report["retained_graphics_inventory"] = graphics_inventory(root)
    for row in report["cpu_requests"]:
        path = root / "native-cold-requests" / (row["token"] + ".request")
        try:
            data = read(path)
            if (len(data) < 109 or data[:8] != b"TKNJOB01" or
                    digest(data).hex() != row["token"] or data[76] not in (0, 1) or
                    not HEX.fullmatch(data[8:72].decode("ascii"))):
                raise ValueError("cold request header/identity mismatch")
            source = data[77:109].hex()
            row["request_record"] = dict(path=str(path), status="header_and_digest_checked",
                                         compiler=data[8:72].decode(), run_compiler_matches=
                                         data[8:72].decode() == compiler if compiler else None,
                                         abi=struct.unpack_from("<I", data, 72)[0],
                                         optimized=bool(data[76]), source=source,
                                         mtime_ns=path.stat().st_mtime_ns)
            sources.add(source)
            payload = data[72:76] + data[77:]
            matched = [record for recorded, record in graphics.get(digest(payload), [])
                       if recorded == payload]
            row["graphics_request"] = dict(
                status="envelope_checked_at_snapshot" if matched else "absent_at_snapshot",
                records=matched)
            row["complete_pipeline_records_referencing_stage"] = []
            for record in matched:
                request_keys[record["key"]] = row
            row["exact_candidate_request"] = cache_record(
                root / "native-candidate-requests" / (row["token"] + ".request"), "request", data)[0]
            # This is exact only when the compiler's normalization leaves the
            # serialized specialization unchanged. Never guess its rewrite rules.
            key = digest(b"TKNSPV01" + data[8:72] + data[76:77] + data[72:76] + data[77:]).hex()
            row["unmodified_request_artifact"] = cache_record(
                root / "native-artifacts" / (key + ".spv-cache"), "artifact")[0]
            row["unmodified_request_artifact"]["key"] = key
        except (OSError, ValueError, UnicodeError) as error:
            row["request_record"] = dict(path=str(path), status="unavailable", error=str(error))
    pipeline_counts, pipeline_times, matches, errors = Counter(), Counter(), defaultdict(list), []
    for path in sorted((root / "native-graphics-pipelines").glob("*.pipeline")):
        try:
            data = read(path, 16384)
            if (len(data) < 44 or data[:8] not in (b"NVNGPS01", b"NVNGPS02") or
                    data[8:40] != digest(data[40:]) or data[8:40].hex() != path.stem):
                raise ValueError("pipeline record header/digest mismatch")
            count = struct.unpack_from("<I", data, 40)[0]
            if not 1 <= count <= 8 or 44 + count * 32 > len(data):
                raise ValueError("pipeline stage request extent")
            magic = data[:8].decode()
            pipeline_counts[magic] += 1
            mtime = path.stat().st_mtime_ns
            pipeline_times[mtime_relation(mtime, report)] += 1
            for at in range(44, 44 + count * 32, 32):
                key = data[at:at + 32].hex()
                if key in request_keys:
                    matches[key].append(dict(key=path.stem, magic=magic,
                                             mtime_ns=mtime))
        except (OSError, ValueError) as error:
            errors.append(dict(path=str(path), error=str(error)))
    for key, row in request_keys.items():
        row["complete_pipeline_records_referencing_stage"].extend(
            dict(stage_request_key=key, **match) for match in matches[key])
    report["complete_pipeline_inventory"] = dict(magic_counts=dict(pipeline_counts),
                                                 mtime_relative_to_run=dict(pipeline_times),
                                                 invalid_records=errors,
                                                 validation="envelope and stage keys only")
    jobs_by_source, jobs_by_key = defaultdict(list), defaultdict(list)
    for row in report["cpu_artifact_jobs"]:
        begin = row.get("begin", {}).get("values", {})
        key, source = str(begin.get("key", "")), str(begin.get("source", ""))
        if HEX.fullmatch(key):
            row["artifact_record"] = cache_record(root / "native-artifacts" / (key + ".spv-cache"), "artifact")[0]
            jobs_by_key[key].append(row["job"])
        if source in sources:
            jobs_by_source[source].append(dict(job=row["job"], key=key, stage=begin.get("stage")))
    for row in report["cpu_requests"]:
        source = row.get("request_record", {}).get("source")
        row["same_source_artifact_jobs_not_an_exact_join"] = jobs_by_source.get(source, [])
        key = row.get("unmodified_request_artifact", {}).get("key")
        row["exact_unmodified_request_compile_jobs"] = jobs_by_key.get(key, [])
    report["offline_coverage"] = dict(current_compiler_directory_present=bool(
        compiler and (root / "native-offline-coverage" / compiler).is_dir()),
        boundary="Directory presence is not a matching specialization or artifact receipt.")
    for key in ("cpu_requests", "cpu_artifact_jobs"):
        cache_times(report[key], report)


def profile_root(manifest, requested):
    command = manifest.get("command", [])
    if command.count("--profile") != 1 or command.index("--profile") + 1 >= len(command):
        raise ValueError("run.json lacks one explicit --profile argument")
    recorded = Path(command[command.index("--profile") + 1])
    if not recorded.is_absolute():
        executable = Path(manifest.get("executable", {}).get("path", ""))
        if not executable.is_absolute() or executable.parent.parent.name != "target":
            raise ValueError("relative profile cannot be anchored to the recorded target executable")
        recorded = executable.parents[2] / recorded
    profile = requested.resolve(strict=True)
    if recorded.resolve(strict=True) != profile:
        raise ValueError("requested profile differs from the run's recorded --profile")
    return (profile / "shader-cache/native-source").resolve(strict=True)


def summary(report):
    return dict(cpu_request_statuses=dict(Counter(r["status"] for r in report["cpu_requests"])),
                cpu_request_scopes=dict(Counter(r["scope"] for r in report["cpu_requests"])),
                driver_statuses=dict(Counter(r["status"] for r in report["driver_jobs"])),
                cpu_compile_begins=sum("begin" in r for r in report["cpu_artifact_jobs"]),
                cpu_compile_successes=sum(r.get("end", {}).get("values", {}).get("success") is True
                                         for r in report["cpu_artifact_jobs"]),
                executed_native_coherence_faults=report["executed_native_coherence_faults"]["header_count"],
                omitted_coherence_fault_headers=report["executed_native_coherence_faults"]["omitted_headers"],
                exact_candidate_request_matches=sum(r.get("exact_candidate_request", {}).get("status") ==
                                                    "envelope_checked_at_snapshot" for r in report["cpu_requests"]))


def print_text(report):
    print(f"Run: {report['run']}\nProfile: {report['profile']}\nCompiler: {report['compiler'] or 'unknown'}")
    print("\nStartup:")
    for row in report["startup"].values():
        print(f"  game.err:{row['line']}: {row['text']}")
    print("\nLast observed progress:")
    for row in report["last_progress"].values():
        print(f"  game.err:{row['line']}: {row['text']}")
    print("\nCounts: " + json.dumps(report["summary"], sort_keys=True))
    print("Complete pipeline records: " + json.dumps(report["complete_pipeline_inventory"], sort_keys=True))
    print_faults(report["executed_native_coherence_faults"])
    print("\nCPU requests (exact artifacts, not driver executables):")
    for row in report["cpu_requests"]:
        record = row.get("request_record", {})
        print(f"  {row['token']} {row['status']} source={record.get('source', 'unknown')}")
        print(f"    retained_graphics={row.get('graphics_request', {}).get('status', 'unknown')} "
              f"exact_candidate={row.get('exact_candidate_request', {}).get('status', 'unknown')} "
              f"full_pipeline_references={len(row.get('complete_pipeline_records_referencing_stage', []))}")
    print("\nDriver jobs (only explicit live queues/credit waits):")
    for row in report["driver_jobs"]:
        result = row.get("worker_return", {}).get("values", {})
        wait = row.get("credit_wait", {}).get("values", {})
        print(f"  id={row['id']} kind={row['kind']} {row['status']} "
              f"words={result.get('spirv_words', wait.get('words', 'unknown'))} "
              f"worker_wall_including_admission_ms={result.get('elapsed_ms', 'unknown')}")
    print("\nEvidence limits:\n" + "\n".join("  " + item for item in report["boundaries"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="exact existing run directory")
    parser.add_argument("--profile", required=True, type=Path, help="recorded profile root; symlink aliases are checked")
    parser.add_argument("--json", action="store_true", help="emit complete structured evidence to stdout")
    args = parser.parse_args()
    try:
        run = args.run.resolve(strict=True)
        manifest = json_file(run / "run.json")
        root = profile_root(manifest, args.profile)
        compiler = manifest.get("executable", {}).get("expected_compiler_id")
        if compiler is not None and not HEX.fullmatch(compiler):
            raise ValueError("invalid recorded compiler identity")
        report = scan_log(run / "game.err")
        report.update(version=3, run=str(run), profile=str(args.profile.resolve()), source_root=str(root),
                      manifest_mtime_ns=(run / "run.json").stat().st_mtime_ns,
                      revision=manifest.get("revision"), compiler=compiler,
                      compiler_verified=manifest.get("executable", {}).get("compiler_id_verified"),
                      snapshot_utc=datetime.now(timezone.utc).isoformat(),
                      run_result=json_file(run / "result.json"), boundaries=BOUNDARIES)
        join_cache(report, root, compiler)
        report["summary"] = summary(report)
        if args.json:
            print(json.dumps(report, indent=2))
        else:
            print_text(report)
        return 0
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"area loading report: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
