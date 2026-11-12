"""Vulkan owner: pipelines, physical memory, completion and presentation."""
from ._shared import captures, logs, memory


def collect(out, phase):
    lines = memory(out) if phase != "build" else []
    images = captures(out) if phase != "build" else []
    if images:
        lines.append("Image for inspection: " + str(images[-1].with_suffix(".png")))
    return lines + logs(out, phase,
                ("vk/", "vk:", "vk.", "vk ", "hud.live:", "VUID", "DeviceFault", "device lost", "pipeline", "readback"),
                ("preparation joined", "pipeline_cache", "device fault", "buffer pool"))
