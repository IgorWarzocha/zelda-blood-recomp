"""Publish compact run facts and bind human scene answers to owned checkpoints."""
import hashlib
import json
from pathlib import Path
import re
from tempfile import NamedTemporaryFile

from diagnostics.frame_causal import number, word


SUMMARY = "phased-summary.json"
SCENES = "phase-scenes.json"


def read_json(path):
    return json.loads(path.read_text()) if path.is_file() else {}


def write_json(path, value):
    with NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as stream:
        temp = Path(stream.name)
        try:
            json.dump(value, stream, indent=2)
            stream.write("\n")
            stream.flush()
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def sha256(path):
    if path.is_file():
        with path.open("rb") as stream:
            return hashlib.file_digest(stream, "sha256").hexdigest()
    return None


def historical_attestation(run, host_sha, pid):
    receipt = read_json(run / "phased-visual-verification.json")
    if (receipt.get("run"), receipt.get("executable_sha256"), receipt.get("host_pid")) == (
            run.name, host_sha, pid):
        return receipt
    return {}


def build_provenance(run, manifest, host_sha, historical):
    build = read_json(run / "build-result.json")
    if build.get("exit_code") == 0 and host_sha and build.get("executable_sha256") == host_sha:
        return dict(source=build["source_at_start"], tracked_source_unchanged=build["tracked_source_unchanged"],
                    provenance="same-run Cargo build")
    if revision := (historical.get("integrator_build_revision") or historical.get("launch_and_build_revision")):
        return dict(source=dict(revision=revision), tracked_source_unchanged=None,
                    provenance="historical integrator attestation matched to executable")
    if build.get("exit_code") == 0 and manifest.get("build_requested"):
        return dict(source=None, tracked_source_unchanged=None,
                    provenance="historical same-run build; precise build source not recorded")
    return dict(source=None, tracked_source_unchanged=None, provenance="prebuilt executable; build source not recorded")


def checkpoint_id(run, checkpoint):
    # The runner chooses the private image; the operator never has to copy its
    # path, hash or clock bounds into an attestation.
    image = run / checkpoint["private_image"]
    return dict(start_ns=checkpoint["start_ns"], end_ns=checkpoint["end_ns"],
                image_sha256=sha256(image))


def scene_answers(run, private, historical, annotations):
    identity = dict(run=run.name, host_pid=private["host_pid"],
                    executable_sha256=private["identity"]["executable"]["sha256"])
    path = run / SCENES
    prior = read_json(path)
    if prior and any(prior.get(key) != value for key, value in identity.items()):
        raise ValueError("scene annotations belong to a different run or executable")
    checkpoints = private["checkpoints"]
    scenes = prior.get("checkpoints", {})
    new_facts = []
    if not prior:
        new_facts.extend((item["checkpoint"], item["scene"], "historical scene attestation")
                         for item in historical.get("scene_inspections", [])
                         if item.get("checkpoint") in checkpoints)
    for name, scene in annotations:
        if name not in checkpoints:
            raise ValueError(f"unknown owned checkpoint: {name}")
        if not scene.strip() or len(scene) > 240 or not scene.isprintable():
            raise ValueError("scene answer must be one printable line of at most 240 characters")
        new_facts.append((name, scene.strip(), "operator scene attestation"))
    for name, scene, provenance in new_facts:
        capture = checkpoint_id(run, checkpoints[name])
        if capture["image_sha256"] is None and provenance == "operator scene attestation":
            raise ValueError(f"checkpoint image unavailable: {name}")
        scenes[name] = dict(capture, scene=scene, provenance=provenance)
    if new_facts:
        write_json(path, dict(identity, checkpoints=scenes))
    confirmed = {}
    for name, fact in sorted(scenes.items()):
        if name not in checkpoints:
            continue
        observed = checkpoint_id(run, checkpoints[name])
        if ((fact["start_ns"], fact["end_ns"]) != (observed["start_ns"], observed["end_ns"])
                or (observed["image_sha256"] and fact["image_sha256"] != observed["image_sha256"])):
            continue
        confirmed[name] = {key: fact[key] for key in ("start_ns", "end_ns", "scene", "provenance")}
    return confirmed


def query_tail(events, overlaps, footer):
    """Bucket unreturned Vulkan query records by issue edge, not retire time."""
    records, results = {}, {}
    duplicates = 0
    for ns, _, kind, line in events:
        if kind not in ("gpu_record", "gpu_result"):
            continue
        key = tuple(number(line, field) for field in ("owner", "generation", "command", "query"))
        target = records if kind == "gpu_record" else results
        if None in key or key in target:
            duplicates += 1
        else:
            target[key] = ns if kind == "gpu_record" else word(line, "result") == "Ok(())"
    counts = {name: dict(records=0, resolved=0, missing=0, unavailable=0) if interval else None
              for name, interval in overlaps.items()}
    outside = dict(records=0, resolved=0, missing=0, unavailable=0)
    for key, ns in records.items():
        bucket = next((counts[name] for name, window in overlaps.items()
                       if window and window[0] <= ns < window[1]), outside)
        bucket["records"] += 1
        field = "missing" if key not in results else "resolved" if results[key] else "unavailable"
        bucket[field] += 1
    return dict(footer_present=footer is not None,
                collection_cap_reached=word(footer or "", "collection_cap_reached") == "true" if footer else None,
                dropped=number(footer or "", "dropped"), missing_reported=number(footer or "", "missing_gpu_results"),
                by_record_phase=counts, recorded_outside_phases=outside,
                malformed_or_duplicate_records=duplicates, unmatched_result_rows=len(results.keys()-records.keys()))


def publishable(run, route, private, tail, metrics, compiler, annotations):
    manifest = read_json(run / "run.json")
    proc = read_json(run / "result.json")
    host_sha = private["identity"]["executable"]["sha256"]
    old = historical_attestation(run, host_sha, private["host_pid"])
    launch = manifest.get("launch_source") or dict(
        revision=manifest.get("revision"), tracked_diff_sha256=None,
        provenance="historical run manifest")
    expected_compiler = manifest["executable"].get("expected_compiler_id")
    identity = dict(launch_source=launch, build=build_provenance(run, manifest, host_sha, old),
                    host_sha256=host_sha, guest_sha256=private["identity"]["native_code"]["sha256"],
                    active_compiler_id=compiler,
                    expected_compiler_id=expected_compiler,
                    active_compiler_matches_expected=compiler == expected_compiler if compiler and expected_compiler else None,
                    expected_compiler_id_verified=manifest["executable"].get("compiler_id_verified"),
                    controller_sha256=private["controller_sha256"],
                    input_events_sha256=sha256(run / "menu-input-events.jsonl"))
    scenes = scene_answers(run, private, old, annotations)
    phases = {}
    for name, row in private["phases"].items():
        black = row["black_checkpoints"]
        phase = {key: row[key] for key in ("checkpoint_bracket_ns", "joined_interval_ns", "cpu",
                                          "guest_presents", "native_probe")}
        if black:
            phase["black_checkpoints"] = dict(count=len(black), loading_indicator_count=sum(
                bool(checkpoint["loading_indicator"]) for checkpoint in black))
            candidate = route["phases"][name].get("transition")
            if candidate:
                phase["first_nonblack_checkpoint"] = {key: candidate[key] for key in
                                                      ("classification", "start_ns", "end_ns")}
        phases[name] = phase
    perf = private["perf"] | dict(
        export_returncode=route["perf"].get("ips.txt_returncode"),
        forced_kill=bool(route["perf"].get("forced_kill")))
    return dict(schema_version=1, run=run.name, identity=identity, clock=private["clock"],
                process=dict(status=proc.get("status"), outcome=proc.get("outcome"), runner_exit=proc.get("runner_exit"),
                             controller_runner_status=route.get("runner_returncode"),
                             runner_escalated_stop=proc.get("runner_escalated_stop")),
                capture=dict(route_failed=bool(route.get("error")), missed_window=bool(route.get("missed_window")),
                             diagnostic_issue_count=len(private["issues"]),
                             load_input_request_ns=private["load_input_ns"],
                             trace_activation_ns=private["trace"]["activation_ns"],
                             trace_observed_end_ns=private["trace"]["conservative_end_ns"]),
                phases=phases, phase_metrics=metrics, perf=perf, vulkan_query_tail=tail, scene_answers=scenes,
                boundary="Joined diagnostic samples and optional scene attestations, not gameplay, audio or timing acceptance.")
