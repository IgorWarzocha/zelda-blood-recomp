#!/usr/bin/env python3
"""Triage retained native shaders without compiling or running the game.

An archive inventory supplies distinct original families. An optional normal
offline preparation event stream or captured dispatch sidecar supplies exact
artifact joins. An unqualified cache filename supplies neither provenance nor
a compiler identity, so unjoined cache files are deliberately not inspected.

Use a frozen input (or exact immutable products named by the join) and run
with ionice -c3 away from gameplay and preparation. Exit 2 means a partial
report; coverage is always limited to the selected inputs.

Use dispatch fallback and expansion ranks to look for lost control flow or
lowering amplification. Compare OpMemoryBarrier density to the original memory
orders; keep OpControlBarrier separate (execution synchronisation). Check a
measured dispatch before interpreting any static signal as a bottleneck.
Rank workgroup and subgroup execution barriers separately and check original
BAR and HMMA encodings before attributing the generated sites.
"""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
import math
import os
from pathlib import Path
import re
import struct
import sys

sys.dont_write_bytecode = True

import shader_scan_formats as fmt


DATA_ERRORS = (OSError, ValueError, struct.error, KeyError, TypeError)
ARTIFACT_PATH = re.compile(r"native-artifacts/([0-9a-f]{64})\.spv-cache\Z")
MAX_LINE = 16 << 20


def identity(value):
    if not isinstance(value, str) or not fmt.HEX.fullmatch(value):
        raise ValueError("expected lowercase SHA-256 identity")
    return value


def dispatches(path, compiler, phase):
    raw = fmt.bounded(path, MAX_LINE)
    doc = json.loads(raw)
    if not isinstance(doc, dict) or doc.get("schema_version") != 1:
        raise ValueError("unsupported dispatch sidecar schema")
    actual = identity(doc["compiler_id"])
    if compiler and compiler != actual:
        raise ValueError("dispatch sidecar compiler differs from selected compiler")
    return actual, doc["dispatches"], phase, fmt.sha(raw).hex()


def events(path, expected, counts, digest):
    nodes = {}
    with path.open("rb") as stream:
        while line := stream.readline(MAX_LINE + 1):
            if len(line) > MAX_LINE:
                raise ValueError("preparation event exceeds line limit")
            digest.update(line)
            row = json.loads(line)
            kind, node = row["kind"], row.get("node", "")
            if kind == "inventory":
                if row.get("version") != 4:
                    raise ValueError("unsupported preparation event schema")
                compiler = identity(row["compiler"])
                if node in nodes and nodes[node] != compiler:
                    raise ValueError("preparation node changed compiler")
                nodes[node] = compiler
            elif kind == "job":
                if node not in nodes:
                    raise ValueError("preparation job precedes versioned compiler inventory")
                counts["prep_jobs_seen"] += 1
                if nodes[node] == expected:
                    yield row
                else:
                    counts["other_compiler_jobs_skipped"] += 1
    if expected not in nodes.values():
        raise ValueError("selected compiler absent from preparation event inventories")


class Shortlist:
    """Keep one best representative per family, independently for each signal."""
    def __init__(self, limit):
        self.limit = limit
        self.ranks = defaultdict(dict)

    def consider(self, lane, score, row):
        items = self.ranks[lane]
        family = row["original"]
        rank = (score, family, row.get("artifact_key", ""))
        if family in items:
            if rank <= items[family][0]:
                return
        elif len(items) >= self.limit:
            worst = min(items, key=lambda item: items[item][0])
            if rank <= items[worst][0]:
                return
            del items[worst]
        items[family] = rank, row

    def results(self):
        return {lane: [row for _, row in sorted(items.values(), reverse=True, key=lambda e: e[0])]
                for lane, items in sorted(self.ranks.items())}


class Scan:
    def __init__(self, args):
        self.args = args
        self.root = args.native_source
        self.counts = Counter()
        self.sources = {}
        self.originals = {}
        self.native_origins = {}
        self.compiled = {}
        self.variant_fingerprints = set()
        self.compiled_families = set()
        self.flow = Counter()
        self.errors = Counter()
        self.examples = []
        self.shortlist = Shortlist(args.limit)
        self.inventory_sha = None
        self.join_sha = None

    def issue(self, kind, context, detail):
        self.errors[kind] += 1
        if len(self.examples) < self.args.limit:
            self.examples.append(dict(kind=kind, context=str(context)[:250],
                                      detail=str(detail)[:250]))

    def source(self, original, expected_stage=None, selected_only=False):
        if original not in self.sources:
            data = fmt.source_record(self.root, original)
            if expected_stage is not None and data["stage"] != expected_stage:
                raise ValueError("archive declaration and original stage differ")
            if (selected_only and self.args.stage != "all" and
                    fmt.STAGES[data["stage"]] != self.args.stage):
                return None
            row = dict(original=original, stage=fmt.STAGES[data["stage"]],
                       archive_rows=self.originals.get(original, (None, 0))[1],
                       **fmt.original_stats(data))
            self.sources[original] = (row, data["native"], data["task_id"])
            self.counts["distinct_originals_scanned"] += 1
            orders = row["order5_loads"] + row["order5_stores"]
            if orders:
                self.counts["order5_originals"] += 1
                self.counts["order5_archive_stage_rows"] += row["archive_rows"]
                self.counts["order5_originals_with_load_and_store"] += bool(
                    row["order5_loads"] and row["order5_stores"])
                self.shortlist.consider("encoded_order5_global_sites", orders, row)
        return self.sources[original]

    def native(self, key, selected_only=False):
        if key not in self.native_origins:
            original, task = fmt.origin_link(self.root, key)
            entry = self.source(original, selected_only=selected_only)
            if entry is None:
                self.native_origins[key] = None
            else:
                _, digest, task_id = entry
                fmt.validate_native(dict(native=digest, task_id=task_id), key, task)
                self.native_origins[key] = original
        return self.native_origins[key]

    def archive(self, targeted):
        try:
            programs, self.originals, self.inventory_sha = fmt.archive_inventory(self.root)
        except FileNotFoundError:
            if not targeted and not self.args.prep_events:
                self.issue("archive_inventory_absent", "native-programs.inventory", "no archive scope")
            return
        except DATA_ERRORS as error:
            self.issue("archive_inventory", "native-programs.inventory", error)
            return
        eligible = {key: (stage, rows) for key, (stage, rows) in self.originals.items()
                    if self.args.stage == "all" or fmt.STAGES[stage] == self.args.stage}
        self.counts["archive_programs_all_stages"] = programs
        self.counts["archive_selected_originals"] = len(eligible)
        self.counts["archive_selected_stage_rows"] = sum(rows for _, rows in eligible.values())
        if targeted:
            return
        for original, (stage, _) in eligible.items():
            try:
                self.source(original, stage)
            except DATA_ERRORS as error:
                self.issue("archive_original", original, error)

    def variant(self, source, key, fingerprint, checksum=None, other_product_ok=False):
        original = source["original"]
        join = original, fingerprint
        if key in self.compiled:
            old_join, old_sha, row = self.compiled[key]
            if (other_product_ok and old_join[0] == original and
                    old_join[1] != fingerprint and old_sha == checksum):
                self.counts["nonprimary_prep_artifact_claims_skipped"] += 1
                return None
            if old_join != join or old_sha != checksum:
                raise ValueError("artifact key has conflicting original/fingerprint/bytes claims")
            self.counts["repeated_variant_claims"] += 1
            return row
        path = self.root / "native-artifacts" / (key + ".spv-cache")
        stats = fmt.spirv_stats(path, fingerprint, checksum, other_product_ok)
        if stats is None:
            self.counts["nonprimary_prep_artifact_claims_skipped"] += 1
            return None
        stage = fmt.STAGES[stats.pop("stage")]
        if source["stage"] != stage:
            raise ValueError("artifact stage differs from original")
        row = dict(source, **stats, artifact_key=key, fingerprint=fingerprint)
        if checksum:
            row["artifact_record_sha256"] = checksum
        row["spirv_words_per_guest_slot"] = row["spirv_words"] / row["guest_slots"]
        row["memory_barriers_per_1000_spirv_instructions"] = (
            1000 * row["memory_barriers"] / row["spirv_instructions"])
        self.compiled[key] = join, checksum, row if self.args.dispatches else None
        self.variant_fingerprints.add((original, fingerprint))
        self.compiled_families.add(original)
        self.flow[row["control_flow"]] += 1
        self.shortlist.consider("largest_spirv", row["spirv_words"], row)
        self.shortlist.consider("word_expansion_per_guest_slot", row["spirv_words_per_guest_slot"], row)
        if row["control_flow"] != "Structured":
            lane = row["control_flow"] + "_largest_spirv"
            self.shortlist.consider(lane, row["spirv_words"], row)
        if row["memory_barriers"]:
            self.counts["variants_with_memory_barriers"] += 1
            self.shortlist.consider("memory_barrier_density",
                                    row["memory_barriers_per_1000_spirv_instructions"], row)
        if row["control_barriers"]:
            self.counts["variants_with_control_barriers"] += 1
            for scope in ("subgroup", "workgroup"):
                sites = row[f"{scope}_control_barriers"]
                if sites:
                    self.shortlist.consider(f"{scope}_control_barrier_sites", sites, row)
        if row["workgroup_memory_barriers"]:
            self.counts["variants_with_workgroup_memory_barriers"] += 1
            self.shortlist.consider("workgroup_memory_barrier_sites",
                                    row["workgroup_memory_barriers"], row)
        if row["workgroup_pointer_visible_loads"] or row["workgroup_pointer_available_stores"]:
            self.counts["variants_with_workgroup_pointer_operands"] += 1
        return row

    def measured(self, path):
        compiler, rows, phase, self.join_sha = dispatches(path, self.args.compiler_id, self.args.phase)
        if not isinstance(rows, list):
            raise ValueError("dispatch list absent")
        self.counts["dispatch_rows_in_sidecar"] = len(rows)
        for index, data in enumerate(rows):
            try:
                if not isinstance(data["phase"], str) or len(data["phase"]) > 80:
                    raise ValueError("invalid dispatch phase")
                if phase and data["phase"] != phase:
                    continue
                self.counts["dispatch_rows_selected"] += 1
                source = self.source(self.native(identity(data["source"])))[0]
                if source["stage"] != "compute":
                    raise ValueError("dispatch source is not compute")
                key = identity(data["artifact_key"])
                timing = {field: data[field] for field in
                          ("phase", "groups", "op_index", "samples", "median_op_ns", "sum_op_ns")}
                if (not isinstance(timing["groups"], str) or len(timing["groups"]) > 80
                        or any(type(timing[f]) is not int or timing[f] < 0
                               for f in ("op_index", "samples", "sum_op_ns"))
                        or not timing["samples"] or type(timing["median_op_ns"]) not in (float, int)
                        or not math.isfinite(timing["median_op_ns"]) or timing["median_op_ns"] < 0):
                    raise ValueError("invalid dispatch timing summary")
                fingerprint = identity(data["fingerprint"])
                try:
                    row = self.variant(source, key, fingerprint)
                except DATA_ERRORS as error:
                    kind = "dispatch_artifact_missing" if isinstance(error, FileNotFoundError) else "dispatch_artifact_invalid"
                    self.issue(kind, f"dispatch row {index}", error)
                    row = dict(source, artifact_key=key, fingerprint=fingerprint)
                    status = kind
                else:
                    status = "validated_cache_artifact"
                    self.counts["dispatch_rows_joined"] += 1
                    self.counts["joined_dispatch_samples"] += timing["samples"]
                self.shortlist.consider("measured_sampled_dispatch_time",
                                        timing["sum_op_ns"], dict(row, sampled_timing=timing,
                                                                  artifact_status=status))
            except DATA_ERRORS as error:
                self.issue("dispatch_join", f"dispatch row {index}", error)
        return compiler

    def offline(self, path):
        compiler = self.args.compiler_id
        digest = hashlib.sha256()
        for job in events(path, compiler, self.counts, digest):
            outcome = job["outcome"]
            if outcome in ("compute", "graphics"):
                stage = self.args.stage
                if stage != "all" and (outcome == "compute") != (stage == "compute"):
                    self.counts["prep_jobs_outside_requested_stage"] += 1
                    continue
            else:
                # Candidate rows name an emitted candidate, not a unique source
                # family. Typed/unavailable rows are not compiled products.
                if outcome not in ("candidate", "typed", "unavailable"):
                    self.issue("prep_job_outcome", job.get("index"), "unsupported preparation outcome")
                else:
                    self.counts[f"prep_{outcome}_jobs_without_direct_join"] += 1
                continue
            self.counts["prep_compiled_jobs_examined"] += 1
            try:
                source = identity(job["source"])
                if outcome == "graphics":
                    native = fmt.graphics_source(self.root, source)
                    original = self.native(native, selected_only=True)
                elif source in self.originals:
                    original = source
                else:
                    try:
                        original = self.native(source)
                    except FileNotFoundError:
                        # Source-only compute jobs name an archive digest, even
                        # if the declaration inventory is absent from this copy.
                        original = source
                if original is None:
                    self.counts["prep_jobs_outside_requested_stage"] += 1
                    continue
                row = self.source(original)[0]
                self.counts["prep_compiled_jobs_selected"] += 1
                fingerprint = identity(job["fingerprint"])
                primary = False
                has_multiple = sum(bool(ARTIFACT_PATH.fullmatch(f["path"])) for f in job["files"]) > 1
                for f in job["files"]:
                    found = ARTIFACT_PATH.fullmatch(f["path"])
                    if not found:
                        continue
                    key = found[1]
                    self.variant(row, key, fingerprint, identity(f["sha256"]), has_multiple)
                    primary |= key in self.compiled and self.compiled[key][0] == (original, fingerprint)
                if not primary:
                    raise ValueError("no validated primary artifact in producer receipt")
                self.counts["prep_compiled_jobs_joined"] += 1
            except DATA_ERRORS as error:
                self.issue("preparation_join", f"{job.get('node')} job {job.get('index')}", error)
        self.join_sha = digest.hexdigest()
        return compiler

    def report(self, compiler):
        self.counts["distinct_compiled_keys_joined"] = len(self.compiled)
        self.counts["distinct_compiled_family_fingerprints"] = len(self.variant_fingerprints)
        self.counts["original_families_with_compiled_variants"] = len(self.compiled_families)
        return dict(schema_version=2, private=True, native_source=str(self.root.resolve()),
                    archive_inventory_body_sha256=self.inventory_sha, compiler_id=compiler,
                    join_input_sha256=self.join_sha,
                    prep_events=str(self.args.prep_events) if self.args.prep_events else None,
                    dispatches=str(self.args.dispatches) if self.args.dispatches else None,
                    stage=self.args.stage, phase=self.args.phase, shortlist_limit=self.args.limit,
                    coverage=dict(self.counts), compiled_control_flow=dict(self.flow),
                    errors=dict(self.errors), error_examples=self.examples,
                    shortlists=self.shortlist.results())


def human(report):
    c = report["coverage"]
    print(f"Originals: {c.get('distinct_originals_scanned', 0):,} checked; "
          f"{c.get('order5_originals', 0):,} with encoded LDG/STG order-5 sites. "
          f"Archive denominator: {c.get('archive_selected_originals', 0):,} distinct selected "
          f"originals / {c.get('archive_selected_stage_rows', 0):,} declaration rows.")
    print(f"Compiled: {c['distinct_compiled_keys_joined']:,} joined keys, "
          f"{c['distinct_compiled_family_fingerprints']:,} family/SPIR-V fingerprints, "
          f"{c['original_families_with_compiled_variants']:,} families. Unjoined cache keys not scanned.")
    if report["compiled_control_flow"]:
        print("Control-flow tags: " + ", ".join(
            f"{flow} {count:,}" for flow, count in sorted(report["compiled_control_flow"].items())))
    if report["dispatches"]:
        print(f"Measured: {c.get('dispatch_rows_joined', 0):,}/{c.get('dispatch_rows_selected', 0):,} "
              f"selected dispatch rows joined; {c.get('joined_dispatch_samples', 0):,} joined samples. "
              "Dispatch shortlist ranks by summed sampled time.")
    if report["prep_events"]:
        print(f"Offline receipts: {c.get('prep_compiled_jobs_joined', 0):,} primary jobs joined; "
              f"{c.get('other_compiler_jobs_skipped', 0):,} other-compiler jobs skipped. "
              "Candidates without a direct owner and nonprimary products are not ranked.")
    print("Static signals are encoded sites, not execution counts, GPU costs or proof of redundancy.")
    for lane, rows in report["shortlists"].items():
        shown = []
        for row in rows[:3]:
            if "sampled_timing" in row:
                t = row["sampled_timing"]
                label = (f"{t['phase']!r} op{t['op_index']} {t['median_op_ns']/1e6:.3f} ms "
                         f"median (n={t['samples']})")
                if row["artifact_status"] != "validated_cache_artifact":
                    label += " [no checked SPIR-V]"
            elif "spirv_words" in row:
                label = (f"{row['stage']} {row['spirv_words']:,} words "
                         f"({row['spirv_words_per_guest_slot']:.1f}x words/guest slot), "
                         f"{row['memory_barriers']} memory / {row['control_barriers']} control barriers "
                         f"({row['workgroup_control_barriers']} workgroup / "
                         f"{row['subgroup_control_barriers']} subgroup control; "
                         f"guest {row['workgroup_bar_encodings']} BAR / {row['hmma_encodings']} HMMA)")
                if lane == "workgroup_memory_barrier_sites":
                    label += f" ({row['workgroup_memory_barriers']} workgroup-scope memory)"
                if lane == "memory_barrier_density":
                    order5 = row["order5_loads"] + row["order5_stores"]
                    label += f" ({row['memory_model']}, guest {order5} order-5 / {row['fence_encodings']} fence)"
                if lane == "word_expansion_per_guest_slot":
                    label += f" ({row['loops']} emitted loops, {row['potential_ldg_stg_probes']} potential LDG/STG probes)"
            else:
                label = f"{row['stage']} {row['order5_loads']} loads / {row['order5_stores']} stores"
            shown.append(label)
        print(f"  {lane}: {'; '.join(shown)}")
    if report["errors"]:
        print(f"Incomplete: {sum(report['errors'].values()):,} skipped errors; see private report.",
              file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("native_source", type=Path, help="frozen native-source root")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--prep-events", type=Path, help="normal shader-server/producer.jsonl")
    modes.add_argument("--dispatches", type=Path, help="private completed dispatch sidecar; exact products only")
    parser.add_argument("--phase", help="analyse only this dispatch phase")
    parser.add_argument("--compiler-id", type=identity,
                        help="required with --prep-events; optional expected identity with --dispatches")
    parser.add_argument("--stage", choices=("all", *fmt.STAGES), default="compute")
    parser.add_argument("--limit", type=int, default=12, help="private shortlist entries per signal (1–50)")
    parser.add_argument("--out", type=Path, required=True, help="new private JSON report (0600)")
    args = parser.parse_args()
    if not 1 <= args.limit <= 50:
        parser.error("--limit must be 1–50")
    if args.dispatches and args.stage not in ("all", "compute"):
        parser.error("--dispatches covers compute only")
    if args.phase and not args.dispatches:
        parser.error("--phase requires --dispatches")
    if ((args.prep_events and not args.compiler_id) or
            (args.compiler_id and not (args.prep_events or args.dispatches))):
        parser.error("--compiler-id requires a joined input and is mandatory for --prep-events")
    if not args.native_source.is_dir():
        parser.error("native-source root does not exist")
    if args.out.exists():
        parser.error("--out must not exist")
    os.nice(max(0, 15 - os.nice(0)))
    scan = Scan(args)
    compiler = None
    scan.archive(targeted=bool(args.dispatches))
    try:
        if args.dispatches:
            compiler = scan.measured(args.dispatches)
        elif args.prep_events:
            compiler = scan.offline(args.prep_events)
    except DATA_ERRORS as error:
        scan.issue("join_input", "dispatches" if args.dispatches else "prep-events", error)
    report = scan.report(compiler)
    try:
        fd = os.open(args.out, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as out:
            json.dump(report, out, indent=2, sort_keys=True)
            out.write("\n")
    except OSError as error:
        print(f"Could not write private report: {error.strerror}", file=sys.stderr)
        return 1
    human(report)
    return 2 if scan.errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
