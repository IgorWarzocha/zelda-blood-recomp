# Lean capture stopped before hardware tracing

The diagnostic from source c711bc6510bc3abee8a736783c48fbef036833d4 failed in host guest-pool admission before any RGP request. It supplies no instruction-path or performance result.

Controller: 20261123T033956.076488Z-rgp-controller. Game: 20261123T033956.520892Z-performance, host PID 1884316. The adjacent JSON receipt records the filtered configuration and outcome from the original controller state.json, game run.json and result.json.

| Fact | Evidence |
| --- | --- |
| SQTT buffer 128 MiB per SE | Both manifests specify 134217728 bytes; driver initialization confirms 128 MiB. |
| Instruction timing enabled | Driver initialization confirms enabled. |
| Instruction SE mask 1 | Both manifests record 1. No captured file/header exists to independently verify the applied mask. |
| Cache counters disabled | Both manifests specify 0; driver initialization confirms disabled. |
| Queue events enabled | Driver initialization confirms enabled. |
| No hardware capture attempted | Controller records zero requests and zero retained files; captures directory contains no .rgp file. |
| Failure | game.err:16085 reports “NVN submission uses pool already closing”, pool 4036. |
| Cleanup | runner exit 1, no escalated stop, original and final performance policy auto, policy_restored=true. |

Driver initialization messages at game.err:111 and 15123 confirm the settings above. The host-only runner transfer removes MESA_VK_TRACE, RADV_THREAD_TRACE, RADV_CACHE_COUNTERS and related controls from Gamescope's environment and supplies them after its command separator to the owned game. The recorded manifests establish the requested host environment; the initialization log independently confirms the buffer and toggle values, but does not print the SE mask.

## Ownership boundary

The failure text comes from host/src/graphics/guest_commands/schedule/retirement.rs, Batch::check_new. It enumerates the application's closing Resources, asks whether a newly submitted native list still uses that original pool, and rejects the list. This is an application ownership guard, not a Vulkan SQTT error.

Mesa 26.2.5's radv_physical_device.c:79–84 reads the cache-counter toggle only for the SPM trace predicate. radv_device.c:566–578 initializes SQTT independently and omits SPM when that predicate is false. tools/radv_sqtt.c:405–415 reads the instruction mask and allocates SQTT storage. common/ac_sqtt.c:378–417 applies the mask to instruction trace tokens.

Those controls do not transition the host's guest-pool owners. They can change diagnostic memory pressure and scheduling: SQTT storage and its GTT staging allocation are created during RGP device initialization, before a trigger. A larger initial buffer can therefore perturb a run even when no trace is requested. That is a possible exposure mechanism, not evidence of the ownership defect's cause. There is no observed SQTT overflow or Vulkan out-of-memory error in this failed run. Resident and executable owners are investigating the original pool's transition and retained uses.

## Primary driver sources

- [Exact-release physical device switch](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_physical_device.c)
- [Exact-release device setup](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_device.c)
- [Exact-release SQTT initialization](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/tools/radv_sqtt.c)
- [Exact-release token selection](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/common/ac_sqtt.c)

This receipt used only closed-run metadata, bounded log reads and source inspection. No profiler, device query, build or game was launched.
