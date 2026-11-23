#!/usr/bin/env python3
"""Export named hardware counters from a real Mesa RGP capture.

The layout follows Mesa 26.2.5 src/amd/common/ac_rgp.c and ac_spm.h from
https://archive.mesa3d.org/mesa-26.2.5.tar.xz. Values are the driver's existing
SPM derivations, not estimates reconstructed from command durations. This does
not decode SQTT wave occupancy or replace the RGP event/instruction views.

Byte rates use samples 1..N against the matching first-to-last timestamp span.
The first counter sample has no preceding timestamp in this capture. Percentage
means are sample means. Component totals permit request/cycle weighted ratios.
"""
from __future__ import annotations

import argparse
from array import array
import csv
import hashlib
import json
import math
import mmap
from pathlib import Path
import statistics
import struct
import sys


UNITS = {1: "percent", 2: "cycles", 4: "bytes", 5: "items"}
CHUNKS = {
    0: "asic", 1: "sqtt_description", 2: "sqtt_data", 3: "api",
    5: "queue_events", 6: "clock_calibration", 7: "cpu", 8: "spm",
    9: "code_objects", 10: "code_loaders", 11: "pipeline_correlations",
    12: "instrumentation", 128: "derived_spm",
}


def unpack(fmt, data, offset=0):
    size = struct.calcsize(fmt)
    if offset < 0 or offset + size > len(data):
        raise ValueError(f"Truncated {fmt} at byte {offset}")
    return struct.unpack_from(fmt, data, offset)


def numbers(kind, data, offset, count):
    size = array(kind).itemsize * count
    if count < 0 or offset < 0 or offset + size > len(data):
        raise ValueError(f"Truncated {kind} array at byte {offset}")
    result = array(kind, data[offset:offset + size])
    if sys.byteorder != "little":
        result.byteswap()
    return result


def text(data, start, length):
    if start < 0 or length < 0 or start + length > len(data):
        raise ValueError("String outside its containing chunk")
    return data[start:start + length].decode("utf-8")


def records(data, offset, count, kind):
    result = []
    for _ in range(count):
        if kind == "counter":
            size, head, name_len, desc_len, children, usage = unpack("<5IB3x", data, offset)
        else:
            size, head, name_len, desc_len, tail = unpack("<5I", data, offset)
            children, usage = (tail, None) if kind == "group" else (0, tail)
        end = offset + size
        if head < (24 if kind == "counter" else 20) or size < head or end > len(data):
            raise ValueError(f"Invalid derived {kind} record at byte {offset}")
        body = offset + head
        name = text(data, body, name_len)
        description = text(data, body + name_len, desc_len)
        ids = list(numbers("I", data, body + name_len + desc_len, children))
        if body + name_len + desc_len + children * 4 > end:
            raise ValueError(f"Derived {kind} fields exceed record size")
        result.append(dict(name=name, description=description, ids=ids,
                           unit=UNITS.get(usage, str(usage)) if usage else None))
        offset = end
    return result, offset


def asic(data):
    if len(data) != 768:
        raise ValueError(f"Unsupported ASIC chunk length {len(data)}")
    _, shader_clock, memory_clock = unpack("<QQQ", data, 16)
    fields = unpack("<22i", data, 40)
    timestamp_hz, max_shader_hz, max_memory_hz = unpack("<QQQ", data, 424)
    memory_ops, memory_type = unpack("<II", data, 448)
    return dict(name=data[152:408].split(b"\0", 1)[0].decode(),
                shader_engines=fields[4], compute_units_per_shader_engine=fields[5],
                simds_per_compute_unit=fields[6], wavefronts_per_simd=fields[7],
                gfxip_level=fields[14], trace_shader_clock_hz=shader_clock,
                trace_memory_clock_hz=memory_clock, timestamp_hz=timestamp_hz,
                max_shader_clock_hz=max_shader_hz, max_memory_clock_hz=max_memory_hz,
                vram_bytes=unpack("<q", data, 128)[0],
                vram_bus_width_bits=unpack("<i", data, 136)[0],
                memory_operations_per_clock=memory_ops, memory_type=memory_type)


def derived(data):
    head, flags, samples, ngroups, ncounters, ncomponents, interval = unpack("<7I", data, 16)
    if head != 44 or flags:
        raise ValueError("Unsupported derived SPM header")
    timestamps = numbers("Q", data, head, samples)
    cursor = head + samples * 8
    groups, cursor = records(data, cursor, ngroups, "group")
    counters, cursor = records(data, cursor, ncounters, "counter")
    components, cursor = records(data, cursor, ncomponents, "component")
    for group in groups:
        for index in group["ids"]:
            if index >= len(counters):
                raise ValueError("Group references a missing counter")
            counters[index]["group"] = group["name"]
    for counter in counters:
        if any(index >= len(components) for index in counter["ids"]):
            raise ValueError("Counter references a missing component")
    for item in counters + components:
        item["values"] = numbers("d", data, cursor, samples)
        cursor += samples * 8
    if cursor != len(data):
        raise ValueError(f"Unparsed derived SPM bytes: {len(data) - cursor}")
    if any(b <= a for a, b in zip(timestamps, timestamps[1:])):
        raise ValueError("Non-increasing SPM timestamps")
    return dict(timestamps=timestamps, sampling_interval_shader_cycles=interval,
                groups=groups, counters=counters, components=components)


def read_capture(path):
    result = {"chunks": []}
    with path.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
        magic, major, minor, _, cursor = unpack("<5I", data)
        if magic != 0x50303042 or (major, minor) != (1, 6):
            raise ValueError("Expected Mesa SQTT file format 1.6")
        result["file_format"] = [major, minor]
        while cursor < len(data):
            ident, vminor, vmajor, size, _ = unpack("<IHHii", data, cursor)
            if size < 16 or cursor + size > len(data):
                raise ValueError(f"Invalid chunk at byte {cursor}")
            kind = ident & 255
            result["chunks"].append(dict(type=CHUNKS.get(kind, str(kind)),
                                         offset=cursor, bytes=size, version=[vmajor, vminor]))
            if kind in (0, 128):
                chunk = data[cursor:cursor + size]
                if kind == 0:
                    result["asic"] = asic(chunk)
                else:
                    if (vmajor, vminor) != (0, 0):
                        raise ValueError("Unsupported derived SPM version")
                    result["spm"] = derived(chunk)
            cursor += size
        result["bytes"] = len(data)
        result["sha256"] = hashlib.sha256(data).hexdigest()
    if "asic" not in result or "spm" not in result:
        raise ValueError("Capture lacks ASIC or derived SPM data")
    return result


def describe(values):
    finite = sorted(v for v in values if math.isfinite(v))
    result = dict(samples=len(values), nonfinite_samples=len(values) - len(finite))
    if finite:
        result.update(min=min(finite), max=max(finite), mean=statistics.fmean(finite),
                      median=statistics.median(finite),
                      p95=finite[math.ceil(len(finite) * .95) - 1],
                      zero_fraction=finite.count(0) / len(finite), sum=math.fsum(finite))
    return result


def summary(capture):
    spm = capture["spm"]
    ticks = spm["timestamps"]
    hz = capture["asic"]["timestamp_hz"]
    duration = (ticks[-1] - ticks[0]) / hz if len(ticks) > 1 else 0
    result = {key: value for key, value in capture.items() if key != "spm"}
    result["spm"] = dict(samples=len(ticks), first_tick=ticks[0] if ticks else None,
                         last_tick=ticks[-1] if ticks else None, sampled_span_seconds=duration,
                         sampling_interval_shader_cycles=spm["sampling_interval_shader_cycles"],
                         counters=[])
    if len(ticks) > 1:
        result["spm"]["median_sample_interval_seconds"] = statistics.median(
            b - a for a, b in zip(ticks, ticks[1:])) / hz
    for counter in spm["counters"]:
        item = {key: value for key, value in counter.items() if key not in ("values", "ids")}
        item["sample_statistics"] = describe(counter["values"])
        if item["unit"] == "percent":
            item["sample_statistics"].pop("sum", None)
        if item["unit"] == "bytes" and duration:
            item["aligned_bytes_per_second"] = math.fsum(counter["values"][1:]) / duration
        item["components"] = []
        for index in counter["ids"]:
            comp = spm["components"][index]
            item["components"].append(dict(name=comp["name"], unit=comp["unit"],
                                           sample_statistics=describe(comp["values"])))
        components = item["components"]
        if (item["unit"] == "percent" and len(components) >= 2
                and components[0]["name"] in ("Requests", "Gpu Busy Cycles")):
            denominator = components[0]["sample_statistics"].get("sum", 0)
            numerator = components[1]["sample_statistics"].get("sum", 0)
            item["weighted_percent"] = 100 * numerator / denominator if denominator else None
            item["weighting"] = dict(numerator=components[1]["name"],
                                      denominator=components[0]["name"])
        result["spm"]["counters"].append(item)
    return result


def export_csv(capture, path):
    spm = capture["spm"]
    ticks = spm["timestamps"]
    hz = capture["asic"]["timestamp_hz"]
    with path.open("w", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["timestamp_ticks", "seconds_from_first_sample"] + [
            f'{c.get("group", "")}/{c["name"]} ({c["unit"]})' for c in spm["counters"]])
        for i, tick in enumerate(ticks):
            writer.writerow([tick, (tick - ticks[0]) / hz] + [
                c["values"][i] for c in spm["counters"]])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    parser.add_argument("--json", type=Path, help="Write the counter and component summary")
    parser.add_argument("--csv", type=Path, help="Write all named counter samples")
    args = parser.parse_args()
    capture = read_capture(args.capture)
    encoded = json.dumps(summary(capture), indent=2, allow_nan=False) + "\n"
    if args.json:
        args.json.write_text(encoded)
        print(args.json)
    else:
        print(encoded, end="")
    if args.csv:
        export_csv(capture, args.csv)
        print(args.csv, file=sys.stderr)


if __name__ == "__main__":
    main()
