"""Vulkan owner: pipelines, physical memory, completion and presentation."""
from ._shared import logs, memory
from ._amdgpu import summary as gpu_telemetry
from ._amdgpu_compare_report import summary as gpu_dpm_comparison


def collect(out, phase):
    lines = memory(out) if phase != "build" else []
    if phase != "build":
        lines += gpu_telemetry(out)
        lines += gpu_dpm_comparison(out)
    return lines + logs(out, phase,
                ("vk/", "vk:", "vk.", "vk ", "hud.live:", "VUID", "DeviceFault", "device lost", "pipeline", "readback"),
                ("preparation joined", "pipeline_cache", "device fault", "buffer pool"))
