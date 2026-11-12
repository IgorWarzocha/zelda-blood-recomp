"""Vulkan owner: pipelines, physical memory, completion and presentation."""
from ._shared import captures, logs, memory
from ._amdgpu import summary as gpu_telemetry


def collect(out, phase):
    lines = memory(out) if phase != "build" else []
    images = captures(out) if phase != "build" else []
    if images:
        lines.append("Image for inspection: " + str(images[-1].with_suffix(".png")))
    if phase != "build":
        lines += gpu_telemetry(out)
    return lines + logs(out, phase,
                ("vk/", "vk:", "vk.", "vk ", "hud.live:", "VUID", "DeviceFault", "device lost", "pipeline", "readback"),
                ("preparation joined", "pipeline_cache", "device fault", "buffer pool"))
