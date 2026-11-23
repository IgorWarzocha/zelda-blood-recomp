# Capture controls in the installed Mesa 26.2.5 release

This is a source check of the exact official `mesa-26.2.5.tar.xz` already retained on the desktop, not a claim derived from current main-branch documentation. No driver build, tool installation or device enumeration was performed.

## Available bounded route

`MESA_VK_TRACE=rgp` with `MESA_VK_TRACE_TRIGGER` starts a trace at a host present boundary. A fresh writable trigger file is consumed and unlinked. `MESA_VK_TRACE_FRAME` selects one frame index. F1 is also documented for X11. The controller's existing file-trigger, closed-file and completion-log checks are the supported route for a bounded series of separate profiles.

`src/vulkan/runtime/vk_instance.c` lines 207–210 reads frame/file controls only when per-submit mode is disabled. `src/vulkan/wsi/wsi_common.c` lines 2328–2361 consumes the file and requests a trace. `src/amd/vulkan/radv_device.c` lines 854–875 turns that request into `sqtt_triggered`.

`src/amd/vulkan/layers/radv_sqtt_layer.c` lines 645–682 stops an active capture at the next successful QueuePresent, then starts a requested capture. Buffer overflow can request a new separate frame after resizing; it is not a continuous multi-frame control. Recreating the trigger would request another separate capture. No supported frame-count/range or begin/end region parameter is present in this path.

Per-submit mode starts and stops around every intercepted graphics/compute submit (`radv_sqtt_layer.c` lines 807–811,941–950), bypasses the frame/file selection and disables buffer auto-resize for failed captures. It is not an appropriate bounded target selector for this renderer.

## RDP is absent from this release

The archive contains no RDP/DevDriver implementation files. `src/amd/vulkan/radv_instance.c` lines 176–182 exposes the RADV trace names `rgp`, `rra`, `gamma`, `ctxroll` and `ranges`; `radv_instance.h` lines 152–165 has no RDP bit. The common instance trace option is `rmv`. Release-local `docs/envvars.rst` lines 382–426 also omits RDP.

Current Mesa documentation now lists `MESA_VK_TRACE=rdp`. That cannot be used as evidence for this installed release. The later wire-up commit `23633d8725791227169977641462f6783b0d4a82` adds the option behind `RADV_SUPPORT_RDP` and an `rdp` build option; it was merged on 2026-11-16. No driver replacement is proposed here.

## Correlation available without a new instrumentation path

The previous closed game's causal trace contains the exact target Source in `nvn_global_access_plan`. The first eight selected occurrences are roughly 0.49–0.64 seconds apart; nearby `wsi_present` rows are about 100 ms apart. Those are CPU preparation/presentation observations, not exact GPU execution endpoints. They explain why a host-present profile can miss a repeatedly prepared target but do not identify an exact start boundary by themselves. A small series with non-harmonic spacing is preferable to inferring execution from installed code.

Primary sources:

- Exact release archive: https://archive.mesa3d.org/mesa-26.2.5.tar.xz
- Current environment documentation, explicitly newer than the checked release: https://docs.mesa3d.org/envvars.html#envvar-MESA_VK_TRACE
- New RDP wiring: https://gitlab.freedesktop.org/mesa/mesa/-/commit/23633d8725791227169977641462f6783b0d4a82
- AMD RGP capture/analysis documentation: https://gpuopen.com/manuals/rgp_manual/
