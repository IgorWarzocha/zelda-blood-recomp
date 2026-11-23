# Hardware profiling availability

Observed on the desktop on 22 November 2026. This receipt separates installed capability, source evidence and the next diagnostic. No profiler was installed or started, no profiling environment or power state was changed, and no extra game run was made.

## Actual device and Vulkan API

One read-only `vulkaninfo` query ran at **23:56:36 UTC**, after normal forest capture `20261122T235136.081242Z` had exited successfully. The selected physical-device block reported:

| Item | Observed result |
| --- | --- |
| Device | AMD Radeon RX 9070 XT (RADV GFX1201) |
| Driver | radv, Mesa 26.2.5-arch1.1 |
| Vulkan API | 1.4.354 |
| `VK_KHR_performance_query` | Not advertised |
| Performance-query feature/property blocks | Not advertised |
| `VK_KHR_pipeline_executable_properties` | Advertised |
| `VK_AMD_shader_core_properties`, `VK_AMD_shader_core_properties2` | Advertised |
| `VK_KHR_shader_clock` | Advertised |

The absent performance-query extension prevents an application from using its portable counter-query API on this device/driver. Primary Mesa source also restricts that extension to GFX10.3 and GFX11-class devices below GFX12, and excludes concurrent RGP tracing because they share counter state. The observed query is the evidence for the installed driver, rather than an assumption that the linked source revision exactly matches its build. [Mesa extension policy](https://chromium.googlesource.com/external/gitlab.freedesktop.org/mesa/mesa/+/887a390ec0349ae6efec74ea3c6de9dbdd2c7f0e/src/amd/vulkan/radv_physical_device.c)

## Installed tools and existing measurements

| Facility | Desktop evidence | Practical use or gap |
| --- | --- | --- |
| `amdgpu_top` | `/usr/bin/amdgpu_top`, package 0.11.5-1 | Device/process activity and resource monitoring |
| `perf` | `/usr/bin/perf`, package 7.2.11-1 | CPU-side sampling and system tracing |
| `vulkaninfo` | `/usr/bin/vulkaninfo`, vulkan-tools 1.4.363.0-1 | Vulkan capability enumeration |
| RADV | `/usr/lib/libvulkan_radeon.so`, vulkan-radeon 1:26.2.5-1 | Contains integrated RGP/SQTT capture controls |
| RGP, RDP, RenderDoc | No executable or package found in checked locations | Offline trace analysis is not currently ready |
| ROCm profiling | `rocprofiler-register` library 0.6.0 found, no `rocprof`/`rocprofv3` executable found | This library alone is not a Vulkan trace analyser |

Discovery covered command lookup, installed package names, `/opt`, `/usr/local/bin`, desktop entries, and targeted filenames under Downloads and the local application directory. It was not a scan of every filesystem location.

Installed RADV strings include `MESA_VK_TRACE`, its frame/trigger/per-submit controls, instruction-timing and queue-event controls, `RADV_THREAD_TRACE_CACHE_COUNTERS`, and `RADV_SPM_COUNTERS_CONFIG`. They also include memory-byte, PCIe-byte and cache-hit counter labels. These establish that the capture implementation is present, not that a usable forest trace has already been collected.

`tools/diagnostics/_amdgpu.py` currently samples sysfs activity percentages, clocks, power, temperature and VRAM/GTT accounting. Its own boundary is device-wide accounting, not bytes transferred or game-exclusive execution. `vk/src/gpu/pipeline_capture.rs` already supports selected native pipeline capture through `ZELDA_NATIVE_PIPELINE_CAPTURE` and obtains pipeline executable statistics. Those compiler resource statistics and ISA can explain theoretical limits but do not measure runtime occupancy or achieved memory throughput.

## Useful next measurement

**RADV's integrated RGP capture is the concrete route to investigate runtime wave occupancy and memory behaviour on this hardware.** Mesa exposes `MESA_VK_TRACE=rgp` with a trigger file or selected frame. Its SQTT implementation has GFX12 paths, and AMD lists RX 9000 support in RGP. RGP's current download is 2.7.1, with Ubuntu 24.04 listed for Linux. Its binary compatibility with this Arch desktop remains unverified. [Mesa capture controls](https://docs.mesa3d.org/envvars.html) · [Mesa GFX12 SQTT implementation](https://chromium.googlesource.com/external/gitlab.freedesktop.org/mesa/mesa/+/dac0019373a2a2cb2ed8b68b066b13dd3d822ef2/src/amd/common/ac_sqtt.c) · [AMD supported hardware and downloads](https://gpuopen.com/rgp/)

RGP can expose wavefront activity, queue timing, cache hits, memory traffic, memory busy/stall counters and instruction latency. These would help distinguish producer gaps, insufficient resident waves and memory stalls. Counter availability still needs to be checked in an actual RADV trace. RGP documents sampled counters rather than continuous exact readings, and deliberately omits the L1 cache counter on RDNA 4 because that cache does not perform caching there. Per-draw attribution of our generated command sequences is also unverified. [AMD event and counter documentation](https://gpuopen.com/manuals/rgp_manual/events_windows/)

A future bounded diagnostic should obtain an RGP analyser, start a separate controlled run with a unique trace trigger path, and trigger a representative forest interval. Correlate the resulting Vulkan presentation interval with guest-present and native execution markers. A host swapchain presentation must not be assumed to contain a complete guest frame. Per-submit tracing is available but bypasses frame/trigger selection, so it is a poor initial choice for this fragmented workload. Direct `rgp` capture avoids depending on Developer Panel integration, whose support varies with driver and tool versions.

## Capture costs and limits

Mesa documents a default 32 MiB SQTT buffer and a separate 32 MiB counter buffer, with automatic growth except during per-submit capture. The SQTT source allocates trace storage per shader engine, so the default is not a single 32 MiB total allocation. Additional readback storage may be required. Cache counters, instruction timing and queue events are enabled by default. These settings matter with the forest's existing VRAM pressure. [Mesa controls](https://docs.mesa3d.org/envvars.html) · [Mesa trace allocation and collection](https://chromium.googlesource.com/external/gitlab.freedesktop.org/mesa/mesa/+/dac0019373a2a2cb2ed8b68b066b13dd3d822ef2/src/amd/vulkan/tools/radv_sqtt.c)

The trace implementation waits for GPU idle around trace boundaries, disables clock gating while tracing, reserves a VMID, and waits for completion before collecting the trace. It checks profiling DPM state on known PCI devices and may refuse capture if the required state is absent. A future capture must account for that requirement and restore any deliberately changed state. No such change was made here. [Mesa SQTT lifecycle](https://chromium.googlesource.com/external/gitlab.freedesktop.org/mesa/mesa/+/dac0019373a2a2cb2ed8b68b066b13dd3d822ef2/src/amd/vulkan/tools/radv_sqtt.c) · [Mesa profiling-state check](https://chromium.googlesource.com/external/gitlab.freedesktop.org/mesa/mesa/+/dac0019373a2a2cb2ed8b68b066b13dd3d822ef2/src/amd/common/ac_sqtt.c)

Trace writes consume bandwidth, and AMD reports profiling overhead in its overview. Use this separate diagnostic to identify the limiting hardware activity, while retaining an ordinary run for FPS acceptance. The available evidence does not yet identify shader occupancy, achieved memory throughput, or idle asynchronous engines in the forest. [AMD profiling overhead](https://gpuopen.com/manuals/rgp_manual/overview_windows/)
