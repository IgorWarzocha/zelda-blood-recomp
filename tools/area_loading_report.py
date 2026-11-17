#!/usr/bin/env python3
"""Join one real run's loading dependencies to its explicit, read-only profile.

No compiler, game, driver or source decoder is launched. Cache envelopes and
exact serialized request identities are evidence, not typed artifact validation,
driver installation, scene recognition or whole-area readiness.
"""
import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import sys

from diagnostics._native_faults import CHUNK_BYTES, NativeFaultHeaders, print_faults


from area_loading_records import HEX, join_cache, sidecar

BOUNDARIES = [
    "Only explicit exact job events establish CPU completion or per-job owner installation.",
    "A completed retained owner pass is separate aggregate evidence, never a per-key READY receipt.",
    "Historical last memory waits are not proof of a current wait; later return/READY resolves that job.",
    "Process outcome and an explicit root visual judgment are separate; neither is synthesized from the other.",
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


def fields(text):
    values = dict(re.findall(r"\b([a-zA-Z_][a-zA-Z_0-9]*)=([^\s;,]+)", text))
    if "CompilationWait {" in text:
        values.update(re.findall(r"\b(available_bytes|requested_bytes|reserve_bytes|reserved_bytes|active|ordered|allocation_limited): ([^\s,}]+)", text))
    return {key: int(value) if value.isdecimal() and key not in ("token", "source", "key", "recipe") else
            value == "true" if value in ("true", "false") else value
            for key, value in values.items()}


def excerpt(line, text):
    return dict(line=line, text=text[:700])


def event(line, text):
    return dict(line=line, values=fields(text))


def scan_log(path):
    cpu, artifacts, drivers, returned = {}, {}, {}, {}
    startup, progress, counts, waits = {}, {}, Counter(), {}
    faults = NativeFaultHeaders()
    before = path.stat()
    log_hash = hashlib.sha256()
    hashed = 0
    with path.open("rb") as stream:
        number = 0
        remaining = before.st_size
        while remaining and (raw := stream.readline(min(CHUNK_BYTES, remaining))):
            remaining -= len(raw)
            hashed += len(raw)
            number += 1
            faults.feed(raw, number)
            log_hash.update(raw)
            text = raw.decode(errors="replace").rstrip()
            if not raw.endswith(b"\n"):
                counts["long_line_prefixes"] += 1
                while remaining and raw and not raw.endswith(b"\n"):
                    raw = stream.readline(min(CHUNK_BYTES, remaining))
                    remaining -= len(raw)
                    hashed += len(raw)
                    faults.feed(raw, number)
                    log_hash.update(raw)
                if not raw.endswith(b"\n"):
                    counts["unterminated_final_line_not_parsed"] += 1
                    continue
            values = None
            if "compiler.memory waiting" in text or "native driver credit wait id=" in text:
                lane = "cpu_unattributed" if "compiler.memory waiting" in text else "driver"
                counts[f"{lane}_memory_wait_events"] += 1
                waits[lane] = dict(**event(number, text),
                    boundary="Historical latest wait in this prefix; no current-wait or source attribution inferred.")
            if "generated=true product_checked=false installation_checked=false" in text:
                counts["generated_pipeline_candidates_not_readiness"] += 1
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
            if "retained graphics preparation QUEUED id=" in text:
                values = fields(text)
                if "id" in values and HEX.fullmatch(str(values.get("recipe", ""))):
                    row = drivers.setdefault(str(values["id"]), dict(id=values["id"], kind="graphics"))
                    row.update(kind="graphics", lane="observed_retained_startup")
                    row["queued"] = event(number, text)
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
        wait_line = row.get("credit_wait", {}).get("line", 0)
        resolved = max((row.get(key, {}).get("line", 0)
                        for key in ("worker_return", "ready", "failed")), default=0)
        if wait_line:
            row["wait_resolution"] = ("later_return_or_owner_event" if resolved > wait_line
                                      else "no_later_resolution_in_prefix")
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
    return dict(startup=startup, last_progress=progress, historical_memory_waits=waits, event_counts=dict(counts),
                executed_native_coherence_faults=faults.report(),
                cpu_requests=list(cpu.values()), cpu_artifact_jobs=list(artifacts.values()),
                driver_jobs=list(drivers.values()), log=dict(path=str(path), lines=number,
                bytes=hashed, initial_size_bytes=before.st_size, file_size_after_read=after.st_size,
                prefix_complete=hashed == before.st_size, initial_mtime_ns=before.st_mtime_ns,
                mtime_ns=after.st_mtime_ns, sha256=log_hash.hexdigest(),
                boundary="Hash covers exactly the bytes consumed, bounded by the initial file size; later appended bytes are excluded.",
                changed_during_read=(before.st_size, before.st_mtime_ns, before.st_ino) !=
                (after.st_size, after.st_mtime_ns, after.st_ino)))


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
    print("\nObserved pipeline records (first 20; snapshot coverage, not readiness):")
    for row in report["observed_pipeline_records"][:20]:
        print(f"  {row['key']} {row['status']} exact_native_jobs={row.get('native_job_ids', [])}")
        for stage in row.get("stages", []):
            print(f"    request={stage['request']} source={stage['source'] or 'unknown'}")
    print("\nCPU requests (first 20; exact artifacts, not driver executables):")
    for row in report["cpu_requests"][:20]:
        record = row.get("request_record", {})
        print(f"  {row['token']} {row['status']} source={record.get('source', 'unknown')}")
        print(f"    retained_graphics={row.get('graphics_request', {}).get('status', 'unknown')} "
              f"exact_candidate={row.get('exact_candidate_request', {}).get('status', 'unknown')} "
              f"full_pipeline_references={len(row.get('complete_pipeline_records_referencing_stage', []))}")
    print("\nCPU artifact jobs (first 20; source matches are contextual only):")
    for row in report["cpu_artifact_jobs"][:20]:
        begin = row.get("begin", {}).get("values", {})
        end = row.get("end", {}).get("values", {})
        print(f"  job={row['job']} key={begin.get('key', 'unknown')} success={end.get('success', 'unknown')}")
    print("\nDriver jobs (first 20; exact queues/credit waits, separate from CPU):")
    for row in report["driver_jobs"][:20]:
        result = row.get("worker_return", {}).get("values", {})
        wait = row.get("credit_wait", {}).get("values", {})
        print(f"  id={row['id']} kind={row['kind']} {row['status']} "
              f"words={result.get('spirv_words', wait.get('words', 'unknown'))} "
              f"worker_wall_including_admission_ms={result.get('elapsed_ms', 'unknown')} "
              f"owner_pass={row.get('owner_pass_boundary', {}).get('status', 'not_joined')}")
    print("\nSelection: " + json.dumps(report["selection"], sort_keys=True))
    print("Historical memory waits (whole prefix): " + json.dumps(report["historical_memory_waits"], sort_keys=True))
    print("Process outcome: " + json.dumps(report["run_result"], sort_keys=True))
    print("Root visual judgment (explicit record only): " + json.dumps(report["root_visual_outcome"], sort_keys=True))
    print("Evidence prefix: " + json.dumps(report["log"], sort_keys=True))
    print("\nEvidence limits:\n" + "\n".join("  " + item for item in report["boundaries"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="exact existing run directory")
    parser.add_argument("--profile", required=True, type=Path, help="recorded profile root; symlink aliases are checked")
    parser.add_argument("--json", action="store_true", help="emit complete selected structured evidence to stdout")
    parser.add_argument("--source", action="append", default=[], help="original source hex prefix (8-64 chars); repeatable")
    parser.add_argument("--recipe", action="append", default=[], help="retained complete recipe hex prefix; repeatable")
    args = parser.parse_args()
    try:
        run = args.run.resolve(strict=True)
        sidecars = {name: sidecar(run / name) for name in
                    ("run.json", "result.json", "root-stop.json", "verification.json",
                     "visual-failure-observation.json")}
        manifest = sidecars["run.json"]["data"]
        root = profile_root(manifest, args.profile)
        compiler = manifest.get("executable", {}).get("expected_compiler_id")
        if compiler is not None and not HEX.fullmatch(compiler):
            raise ValueError("invalid recorded compiler identity")
        report = scan_log(run / "game.err")
        report.update(version=4, run=str(run), profile=str(args.profile.resolve()), source_root=str(root),
                      manifest_mtime_ns=(run / "run.json").stat().st_mtime_ns,
                      revision=manifest.get("revision"), compiler=compiler,
                      compiler_verified=manifest.get("executable", {}).get("compiler_id_verified"),
                      snapshot_utc=datetime.now(timezone.utc).isoformat(),
                      run_result=sidecars["result.json"]["data"],
                      root_visual_outcome=sidecars["root-stop.json"]["data"],
                      sidecar_evidence=sidecars, boundaries=BOUNDARIES)
        join_cache(report, root, compiler, args.source, args.recipe)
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
