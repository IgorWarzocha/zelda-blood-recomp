"""Checked existing request/recipe records for the offline area loading report."""
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re
import struct

HEX = re.compile(r"[0-9a-f]{64}\Z")
LIMIT = 1024 * 1024


def read(path, limit=LIMIT):
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"file exceeds {limit} bytes: {path}")
    return data


def digest(data):
    return hashlib.sha256(data).digest()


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
                    mtime_ns=path.stat().st_mtime_ns, sha256=digest(data).hex()), data
    except (OSError, ValueError) as error:
        return dict(status="invalid_or_unreadable", path=str(path), error=str(error)), None


def mtime_relation(value, report):
    if value < report["manifest_mtime_ns"]:
        return "before_run_manifest"
    return "within_captured_log_times" if value <= report["log"].get("initial_mtime_ns", report["log"]["mtime_ns"]) else "after_captured_log"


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
    magics = (b"TKNGFX01", b"TKNGFX02", b"TKNGFX03", b"TKNGFX04", b"TKNGFX05")
    for path in sorted((root / "native-graphics-requests").glob("*.request")):
        try:
            data = read(path)
            if len(data) < 44 or data[:8] not in magics or digest(data).hex() != path.stem:
                raise ValueError("graphics request envelope/identity mismatch")
            magic = data[:8].decode()
            counts[magic] += 1
            record = dict(status="envelope_checked_at_snapshot", path=str(path),
                          key=path.stem, magic=magic, bytes=len(data),
                          source=data[12:44].hex(), abi=struct.unpack_from("<I", data, 8)[0],
                          mtime_ns=path.stat().st_mtime_ns)
            payload = data[8:]
            records[digest(payload)].append((payload, record))
        except (OSError, ValueError) as error:
            errors.append(dict(path=str(path), error=str(error)))
    return records, dict(magic_counts=dict(counts), invalid_records=errors,
                         validation="envelope and exact serialized payload only")


def join_cache(report, root, compiler, source_selectors=(), recipe_selectors=()):
    request_keys, sources = defaultdict(list), set()
    graphics, report["retained_graphics_inventory"] = graphics_inventory(root)
    requests = {record["key"]: record for bucket in graphics.values() for _, record in bucket}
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
                request_keys[record["key"]].append(row)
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
    pipelines = {}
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
            keys = [data[at:at + 32].hex() for at in range(44, 44 + count * 32, 32)]
            pipelines[path.stem] = dict(key=path.stem, path=str(path), magic=magic,
                bytes=len(data), sha256=digest(data).hex(), mtime_ns=mtime,
                status="envelope_and_stage_keys_checked_at_snapshot",
                stages=[dict(request=key, source=requests.get(key, {}).get("source"),
                             request_status=requests.get(key, {}).get("status", "absent_at_snapshot"))
                        for key in keys])
            for at in range(44, 44 + count * 32, 32):
                key = data[at:at + 32].hex()
                if key in request_keys:
                    matches[key].append(dict(key=path.stem, magic=magic,
                                             mtime_ns=mtime))
        except (OSError, ValueError) as error:
            errors.append(dict(path=str(path), error=str(error)))
    for key, rows in request_keys.items():
        for row in rows:
            row["complete_pipeline_records_referencing_stage"].extend(
                dict(stage_request_key=key, **match) for match in matches[key])
    report["complete_pipeline_inventory"] = dict(magic_counts=dict(pipeline_counts),
                                                 mtime_relative_to_run=dict(pipeline_times),
                                                 invalid_records=errors,
                                                 validation="envelope and stage keys only")
    select_evidence(report, requests, pipelines, source_selectors, recipe_selectors)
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
    for key in ("cpu_requests", "cpu_artifact_jobs", "observed_graphics_requests", "observed_pipeline_records"):
        cache_times(report[key], report)



def select_evidence(report, requests, pipelines, source_selectors, recipe_selectors):
    """Select exact recorded links; same-source compile jobs remain context only."""
    for value in (*source_selectors, *recipe_selectors):
        if re.fullmatch(r"[0-9a-f]{8,64}", value) is None:
            raise ValueError("selectors must be 8-64 lowercase hexadecimal characters")
    selected = bool(source_selectors or recipe_selectors)
    all_sources = {r["source"] for r in requests.values()}
    all_sources.update(str(r.get("begin", {}).get("values", {}).get("source", ""))
                       for r in report["cpu_artifact_jobs"])
    all_sources.update(r.get("request_record", {}).get("source", "")
                       for r in report["cpu_requests"])
    sources = {source for source in all_sources if HEX.fullmatch(source)
               and any(source.startswith(prefix) for prefix in source_selectors)}
    queued = {str(r.get("queued", {}).get("values", {}).get("recipe", ""))
              for r in report["driver_jobs"] if r.get("lane") == "observed_retained_startup"}
    if selected:
        recipes = {key for key in pipelines.keys() | queued
                   if any(key.startswith(prefix) for prefix in recipe_selectors)}
        recipes.update(key for key, record in pipelines.items()
                       if any(stage["source"] in sources for stage in record["stages"]))
    else:
        recipes = queued | {r["key"] for row in report["cpu_requests"]
                            for r in row.get("complete_pipeline_records_referencing_stage", [])}
    stage_keys = {stage["request"] for key in recipes if key in pipelines
                  for stage in pipelines[key]["stages"]}
    sources.update(requests[key]["source"] for key in stage_keys if key in requests)
    before = {key: len(report[key]) for key in ("cpu_requests", "cpu_artifact_jobs", "driver_jobs")}
    if selected:
        report["cpu_requests"] = [r for r in report["cpu_requests"]
                                 if r.get("request_record", {}).get("source") in sources]
        report["cpu_artifact_jobs"] = [r for r in report["cpu_artifact_jobs"]
                                      if r.get("begin", {}).get("values", {}).get("source") in sources]
        report["driver_jobs"] = [r for r in report["driver_jobs"]
                                if r.get("lane") == "observed_retained_startup"
                                and r.get("queued", {}).get("values", {}).get("recipe") in recipes]
    stage_keys.update(r["key"] for row in report["cpu_requests"]
                      for r in row.get("graphics_request", {}).get("records", []))
    if selected:
        stage_keys.update(key for key, record in requests.items() if record["source"] in sources)
    report["observed_graphics_requests"] = [requests[key] for key in sorted(stage_keys) if key in requests]
    report["observed_pipeline_records"] = [
        dict(pipelines[key], native_job_ids=[r["id"] for r in report["driver_jobs"]
             if r.get("queued", {}).get("values", {}).get("recipe") == key])
        if key in pipelines else dict(key=key, status="absent_at_snapshot")
        for key in sorted(recipes) if HEX.fullmatch(key)]
    boundary = report["startup"].get("graphics_pipelines")
    for row in report["driver_jobs"]:
        if row.get("lane") != "observed_retained_startup":
            continue
        returned = row.get("worker_return")
        completed = bool(boundary and returned and returned["line"] < boundary["line"]
                         and returned["values"].get("success") is True)
        row["owner_pass_boundary"] = dict(
            status="completed_pass_after_successful_return" if completed else "not_established_in_prefix",
            aggregate_pass=boundary if completed else None,
            per_key_installation="requires_explicit_owner_ready; aggregate_count_is_not_a_receipt")
    report["selection"] = dict(source_prefixes=list(source_selectors), recipe_prefixes=list(recipe_selectors),
        selected_stage_sources=sorted(sources), counts_before_selection=before,
        excluded_job_counts={key: count - len(report[key]) for key, count in before.items()},
        boundary="Startup, waits and outcomes describe the whole prefix. Selected driver jobs require an exact recipe link; omitted unjoined jobs are unknown for these selectors. Source-matched CPU jobs are contextual, not exact request or executable joins.")


def sidecar(path):
    if not path.exists():
        return dict(path=str(path), status="not_recorded", data={})
    data = read(path)
    return dict(path=str(path), status="read", bytes=len(data), sha256=digest(data).hex(),
                data=json.loads(data))
