#!/usr/bin/env python3
"""Preserve bounded metadata for the authentic Build22 LEA validation."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import struct
import subprocess

WORK = Path("/home/igorw/Documents/zelda-worktrees/forest-bounded-lea-20261117")
INTEGRATION = Path("/home/igorw/Documents/zelda-worktrees/forest-runtime-image-integration-20261116")
ROOT = Path("/home/igorw/Documents/zelda-rust/build/profile-rust/shader-cache/native-source")
OUT = WORK / "build/diagnostics/bounded-unsigned-lea-20261117"
REVISION = "40073e575784360a329c9c013561f5122682418c"
COMPILER = "6ae4a7bda83433853420a3c6e24d6f147590cc158b2f95f069a6aa2ae845f6b7"
SOURCE = "ab343f95687f12cf370aef27bf20a28490ae733b54d2297d7ac05eea393cc412"
RUN = INTEGRATION / "build/diagnostics/20261117T061002.055198Z-performance"

def sha(data):
    return hashlib.sha256(data).hexdigest()

def metadata(path):
    raw = path.read_bytes()
    return dict(path=str(path), sha256=sha(raw), data=json.loads(raw))

helper = WORK / "build/diagnostics/run17b-final-pipeline-20261117/join_pipeline.py"
spec = importlib.util.spec_from_file_location("saved_artifact", helper)
shared = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shared)

report = dict(schema=1, revision=REVISION, source_change="702505967cd4419db6a8a7159c4767be683b04c2",
              compiler=COMPILER, source=SOURCE,
              method="Read authentic saved analyzer results and retained request/artifact/recipe files; no compiler or GPU invocation.",
              artifact_reader=dict(path=str(helper), sha256=sha(helper.read_bytes())),
              build=metadata(INTEGRATION / "build/forest-build-22/result.json"),
              analysis=metadata(INTEGRATION / "build/forest-build-22/analysis/result.json"))
assert report["build"]["data"]["revision"] == REVISION
assert report["build"]["data"]["compiler_id"] == COMPILER
analysis_path = INTEGRATION / "build/forest-build-22/analysis/fragment-inspect.txt"
analysis = analysis_path.read_bytes()
assert sha(analysis) == report["analysis"]["data"]["output_sha256"]
report["observed_analysis"] = dict(instruction=688, bank=0, byte=1296, access=3, width=4,
    independent_range_min=0, independent_range_max=4294967292,
    unresolved_global=False, unresolved_global_access=0,
    earlier_unresolved_3="Source-derived expectation; no freshly executed before-inspector comparison.")
products = []
for old, new, expected in [
    ("3a4510dc14a0215acfccaf6943ad5659f8e739440a86d51a43d0a46eb41cc453",
     "7cee940988b3458f535224c9782972afd7a4b41c5f8f56d5f7a931e4a0b679aa",
     "9d8efedbf19392aedf1a8c276d1d36d6e1a27d0e0ed4a0c35c57ea7742f012d0"),
    ("a2eecf44aef692939c86ff3faf4786af76bd8862c694028af4dd9248d2cf1081",
     "bb9ba79e83392735508c77792deaa8b0f7b8781d30fe17dab2180f37a4e7faa2",
     "51b1366fa39c8dd09b450834c8d8324aad950c6d6fe44c19d381c326dcbac347"),
]:
    before = (ROOT / "native-cold-requests" / (old + ".request")).read_bytes()
    after = (ROOT / "native-cold-requests" / (new + ".request")).read_bytes()
    assert sha(before) == old and sha(after) == new
    assert before[:8] == after[:8] == b"TKNJOB01" and before[72:] == after[72:]
    assert after[8:72].decode() == COMPILER and after[77:109].hex() == SOURCE
    canonical = shared.Reader(after[109:]).spec()
    assert not canonical["inputs"] and canonical["outputs"] == [0]
    assert canonical["tail"] == [1, 1, 0]
    canonical["outputs"] = []
    for image in canonical["images"]:
        assert image[2] == 0 and image[3] != 4 and image[1] == 1
        image[8] = 0
    for sampler in canonical["samplers"]:
        assert sampler[1] == 1 and sampler[2] in ([], [[7, 7, 7]])
    artifacts = []
    for raw in (before, after):
        key = sha(b"TKNSPV01" + raw[8:72] + raw[76:77] + raw[72:76]
                  + raw[77:109] + shared.encode(canonical))
        artifacts.append(dict(compiler=raw[8:72].decode(),
                              artifact=shared.artifact(ROOT, key, 4)))
    assert artifacts[1]["artifact"]["key"] == expected
    assert artifacts[0]["artifact"]["fingerprint"] == artifacts[1]["artifact"]["fingerprint"]
    products.append(dict(old_request=old, new_request=new, request_bytes=len(after),
        specialization_equal=True, identical_full_fingerprint=True, products=artifacts,
        current_graphics_request=sha(b"TKNGFX04" + after[72:76] + after[77:])))
report["products"] = products

selected = {}
need = {
    1516: "token=bb9ba79e", 1525: "key=51b1366f", 1550: "token=bb9ba79e",
    1563: "token=7cee9409", 1578: "key=9d8efedb", 1594: "token=7cee9409",
    12293: "QUEUED id=595", 12328: "id=595 typed=true",
    13479: "QUEUED id=1145", 13498: "id=1145 typed=true",
    14561: "owner_installed=898", 64886: "nvn.root_extent_rejected source=" + SOURCE,
}
digest = hashlib.sha256()
byte_count = 0
with (RUN / "game.err").open("rb") as stream:
    for line_number in range(1, max(need) + 1):
        line = stream.readline(1024 * 1024)
        assert line and line.endswith(b"\n")
        digest.update(line)
        byte_count += len(line)
        if line_number in need:
            text = line.decode().rstrip("\n")
            assert need[line_number] in text
            selected[str(line_number)] = text
report["log_prefix"] = dict(path=str(RUN / "game.err"), logical_lines=max(need),
                           bytes=byte_count, sha256=digest.hexdigest(), final_log_hash=False)
report["exact_log_rows"] = selected
report["recipes"] = []
for key, job, words in [
    ("3bcf8c64103d7a666ccfb7cad6e88a60c0b14a6659184a8690f4718abaa898fe", 595, 7924),
    ("7fcd19cd1ddcce4c7fdedb798c57a969ef5372007da16c0238f0424c21bb6ecf", 1145, 9306),
]:
    path = ROOT / "native-graphics-pipelines" / (key + ".pipeline")
    raw = path.read_bytes()
    assert len(raw) == 424 and raw[:8] == b"NVNGPS01"
    assert sha(raw[40:]) == key == raw[8:40].hex()
    count = struct.unpack_from("<I", raw, 40)[0]
    report["recipes"].append(dict(key=key, file_sha256=sha(raw), bytes=len(raw),
        mtime_ns=path.stat().st_mtime_ns, queued_id=job, total_words=words,
        stage_requests=[raw[44+i*32:76+i*32].hex() for i in range(count)]))
owner = "nvn/src/native/replay/graphics/native/retained.rs"
owner_data = subprocess.check_output(["git", "show", REVISION + ":" + owner], cwd=INTEGRATION)
assert b'pending.remove(&id).expect("retained graphics job")' in owner_data
assert b"while !pending.is_empty()" in owner_data
report["installation_owner"] = dict(path=owner, sha256=sha(owner_data),
    proof="Both exact queued IDs returned successfully. The completed retained phase drains every pending ID through native_pipelines insertion before its owner_installed summary. No per-ID installation log is claimed.",
    later_draw_limit="The root_extent row proves live source analysis activation; it does not identify that draw's exact fixed-state recipe.")
report["runtime_bound"] = dict(command=[5168640032,70802,22208],
    base="0x25e90d000", original_allocation_bytes=23360, offset_min=0,
    offset_max=4294967292, access_width=4, exclusive_end="0x35e90d000",
    earlier_table="0x1af9b6580",
    qualification="This observed nonwrapping window excludes the earlier low table address. Run20d's writer base was not retained; no retrospective table exclusion or executed-store claim.")
report["validation_boundary"] = dict(standalone_validator_executed=False,
    runtime_cpu_products="Both ordinary isolated exact jobs exited successfully under the genuine new compiler.",
    emitted_code="Both cached products retain the old compiler's full SPIR-V/ABI/stage fingerprint.",
    forest_acceptance=False, normal_white_world_cause_established=False,
    frame_dump_fault_resolved=False)
output = OUT / "run22-validation.json"
output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
print(json.dumps(dict(path=str(output), sha256=sha(output.read_bytes()),
                      products=len(products), prefix_bytes=byte_count)))
