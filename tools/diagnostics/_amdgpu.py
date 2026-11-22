"""Read-only AMD clock/power observations in the existing real-game loop."""
import json
from pathlib import Path
import re
import struct
from statistics import median
import time

DURATION = 60.0


def read(path, errors):
    try:
        return path.read_text().strip()
    except OSError as error:
        errors[path.name] = str(error)
        return None


def integer(path, errors):
    value = read(path, errors)
    if value is None:
        return None
    try:
        return int(value)
    except ValueError:
        errors[path.name] = "not an integer: " + value[:80]
        return None


def metrics(path):
    # Linux drivers/gpu/drm/amd/include/kgd_pp_interface.h, gpu_metrics_v1_3:
    # https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/include/kgd_pp_interface.h
    # Explicit offsets include the ABI's natural uint64 alignment. Other
    # revisions stay opaque: never reinterpret them using this layout.
    try:
        with path.open("rb") as stream:
            data = stream.read(512)
    except OSError as error:
        return dict(unavailable=str(error))
    result = dict(raw_hex=data.hex())
    if len(data) < 4:
        return dict(**result, unavailable="truncated header")
    size, major, minor = struct.unpack_from("<HBB", data)
    result.update(size=size, format_revision=major, content_revision=minor)
    if (size, major, minor) != (120, 1, 3) or len(data) != size:
        return dict(**result, unavailable="unsupported metrics layout")
    fields = {
        "average_gfx_activity_percent": (16, "H"),
        "average_umc_activity_percent": (18, "H"),
        "average_socket_power_w": (22, "H"),
        "system_clock_counter_ns": (32, "Q"),
        "average_gfxclk_mhz": (40, "H"),
        "average_uclk_mhz": (44, "H"),
        "current_gfxclk_mhz": (54, "H"),
        "current_uclk_mhz": (58, "H"),
        "throttle_status_asic": (68, "I"),
        "firmware_timestamp_10ns": (96, "Q"),
        "indep_throttle_status": (112, "Q"),
    }
    for name, (offset, kind) in fields.items():
        value = struct.unpack_from("<" + kind, data, offset)[0]
        result[name] = None if value == (1 << (8 * struct.calcsize(kind))) - 1 else value
    return result


class Sampler:
    def __init__(self, out, pci, after_seconds=0):
        if not re.fullmatch(r"[0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7]", pci):
            raise ValueError("GPU telemetry requires a full PCI address")
        self.root = Path("/sys/bus/pci/devices") / pci
        errors = {}
        if read(self.root / "vendor", errors) != "0x1002":
            raise ValueError(f"GPU telemetry target is not a readable AMD device: {pci}: {errors}")
        self.hwmon = next((p for p in sorted((self.root / "hwmon").glob("hwmon*"))
                           if read(p / "name", errors) == "amdgpu"), None)
        self.out = out
        self.count = 0
        self.anchor = None
        self.delay = after_seconds
        self.closed = False
        self.metadata = dict(pci=pci, device=read(self.root / "device", errors),
                             hwmon=str(self.hwmon) if self.hwmon else None,
                             duration_seconds=DURATION, after_present_delay_seconds=after_seconds, state="armed", errors=errors,
                             units="hwmon freq Hz, power uW, temperatures mC; memory capacity/usage bytes; metrics fields carry units",
                             boundary="first displayed guest-present marker observed by runner; host wall timestamps align native logs; device-wide samples, not game-exclusive GPU busy time; no writes")
        # Linux amdgpu sysfs device-wide accounting, not transferred bytes.
        # https://docs.kernel.org/gpu/amdgpu/driver-misc.html#gpu-memory-usage-information
        self.metadata["memory_capacity_bytes"] = {name: integer(
            self.root / ("mem_info_" + field + "_total"), errors)
            for name, field in (("vram", "vram"), ("visible_vram", "vis_vram"), ("gtt", "gtt"))}
        if self.hwmon:
            self.metadata["sensor_labels"] = {name: read(self.hwmon / name, errors) for name in (
                "freq1_label", "freq2_label", "power1_label", "temp1_label", "temp2_label", "temp3_label")}
        self.save()

    def save(self):
        (self.out / "gpu-telemetry.json").write_text(json.dumps(self.metadata, indent=2))

    def observe(self, elapsed, present_at):
        if self.closed or present_at is None:
            return
        if elapsed < present_at + self.delay:
            return
        if self.anchor is None:
            self.anchor = present_at + self.delay
            self.metadata.update(state="capturing", anchor_run_elapsed=self.anchor,
                                 anchor_observed_wall_ns=time.time_ns())
            self.save()
        if elapsed - self.anchor >= DURATION:
            self.finish("duration")
            return
        started = time.monotonic_ns()
        errors = {}
        sample = dict(wall_ns=time.time_ns(), monotonic_ns=started,
                      run_elapsed=elapsed, after_present_seconds=elapsed - present_at,
                      capture_elapsed_seconds=elapsed - self.anchor,
                      gpu_busy_percent=integer(self.root / "gpu_busy_percent", errors),
                      mem_busy_percent=integer(self.root / "mem_busy_percent", errors),
                      performance_level=read(self.root / "power_dpm_force_performance_level", errors),
                      power_profile_mode=read(self.root / "pp_power_profile_mode", errors),
                      dpm_sclk=read(self.root / "pp_dpm_sclk", errors),
                      dpm_mclk=read(self.root / "pp_dpm_mclk", errors),
                      gpu_metrics=metrics(self.root / "gpu_metrics"))
        sample["memory_used_bytes"] = {name: integer(
            self.root / ("mem_info_" + field + "_used"), errors)
            for name, field in (("vram", "vram"), ("visible_vram", "vis_vram"), ("gtt", "gtt"))}
        if self.hwmon:
            sample["hwmon"] = {name: integer(self.hwmon / name, errors) for name in (
                "freq1_input", "freq2_input", "power1_average", "power1_cap", "power1_cap_default",
                "temp1_input", "temp2_input", "temp3_input", "temp1_crit", "temp2_crit", "temp3_crit")}
        sample.update(read_duration_ns=time.monotonic_ns() - started, errors=errors)
        with (self.out / "gpu-telemetry.jsonl").open("a") as stream:
            stream.write(json.dumps(sample) + "\n")
        self.count += 1
        if self.count >= 160:
            self.finish("sample-budget")

    def finish(self, reason="run-exit"):
        if not self.closed:
            self.closed = True
            self.metadata.update(state="closed", reason=reason, samples=self.count)
            self.save()


def summary(out):
    path = out / "gpu-telemetry.json"
    if not path.exists():
        return []
    meta = json.loads(path.read_text())
    samples_path = out / "gpu-telemetry.jsonl"
    rows = [json.loads(line) for line in samples_path.read_text().splitlines()] if samples_path.exists() else []
    active = [row for row in rows if (row.get("gpu_busy_percent") or 0) > 0]
    clocks = [row["hwmon"]["freq1_input"] / 1e6 for row in active
              if row.get("hwmon", {}).get("freq1_input") is not None]
    memory_clocks = [row["hwmon"]["freq2_input"] / 1e6 for row in active
                     if row.get("hwmon", {}).get("freq2_input") is not None]
    memory_activity = [row["mem_busy_percent"] for row in active
                       if row.get("mem_busy_percent") is not None]
    memory_usage = {name: [row["memory_used_bytes"][name] for row in rows
                          if row.get("memory_used_bytes", {}).get(name) is not None]
                    for name in ("vram", "visible_vram", "gtt")}
    memory_ranges = {name: dict(min=min(values), median=median(values), max=max(values))
                     for name, values in memory_usage.items() if values}
    power = [row["hwmon"]["power1_average"] / 1e6 for row in active
             if row.get("hwmon", {}).get("power1_average") is not None]
    caps = sorted({(row["hwmon"].get("power1_cap"), row["hwmon"].get("power1_cap_default"))
                   for row in rows if "hwmon" in row}, key=str)
    throttles = sorted({row["gpu_metrics"].get("indep_throttle_status") for row in rows
                        if row["gpu_metrics"].get("indep_throttle_status") is not None})
    gaps = [b["monotonic_ns"] - a["monotonic_ns"] for a, b in zip(rows, rows[1:])]
    span = rows[-1].get("capture_elapsed_seconds", rows[-1]["after_present_seconds"]) if rows else None
    errors = sum(bool(row["errors"]) or "unavailable" in row["gpu_metrics"] for row in rows)
    return [f"GPU telemetry pci={meta['pci']} state={meta['state']} samples={len(rows)} span_seconds={span} unavailable_samples={errors} max_sample_gap_ms={max(gaps, default=0)/1e6:.1f}; {meta['boundary']}",
            f"GPU nonzero-busy observations={len(active)} gfx_clock_mhz_range={min(clocks) if clocks else None}..{max(clocks) if clocks else None} memory_clock_mhz_range={min(memory_clocks) if memory_clocks else None}..{max(memory_clocks) if memory_clocks else None} memory_clock_mhz_median={median(memory_clocks) if memory_clocks else None} memory_busy_percent_median={median(memory_activity) if memory_activity else None} power_w_range={min(power) if power else None}..{max(power) if power else None} cap/default_uW={caps} independent_throttle_masks={throttles}; join clocks/activity with actual work supply and completions; raw gpu-telemetry.jsonl",
            f"GPU device-wide memory capacity_bytes={meta.get('memory_capacity_bytes')} used_bytes={memory_ranges}; capacity/usage accounting is separate from transferred bytes and memory-controller activity"]
