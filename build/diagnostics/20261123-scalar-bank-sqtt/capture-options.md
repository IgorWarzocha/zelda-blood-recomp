# Bounded instruction-capture controls

## Purpose and current limit

This change makes the next real forest instruction-path check smaller and avoids known buffer-growth retries. It changes diagnostic capture settings only. It does not establish that the immutable CBUF branch executes, and timings from different cache-counter/SE configurations must not be presented as an elapsed-performance comparison. The ordinary untraced forest run remains the FPS gate.

The warm source 80302a8c diagnostic (controller 20261123T030546.114479Z, host 1826032) retained five host-present intervals. The complete executed-PSO lists from frames 4468 (83 entries) and 4736 (20 entries) did not contain any of the four same-run Source a982c9d9 variants: 0268c0d604448941, 6eed3560a4a123c0, f1fbe8094bc838de, 565c6ea979145e8c. Frame 4599's 120 copied entries were only a partial list. Frames 4324 and 4879 had not yet been opened when normal validation resumed. A static installed code-object match is not evidence of executed SMEM.

The warm driver's game.err reports SQTT growth to 64 then 128 MiB per SE and SPM growth to 64, 128 then 256 MiB. Exact release code returns a failed capture when either trace is incomplete, then the present wrapper may start a later-frame retry. Therefore a retained file need not represent the first requested interval. This qualifies the missing-target observation; it does not prove which discarded interval contained the target.

## Optional controller arguments

All new storage and instruction options are unset by default. Existing trace defaults, clocks, trigger cadence, file-close checks and restoration remain unchanged. The capture-count ceiling is now 12 (default 3); each request still waits for the previous trace to close and be retained. This permits a bounded search for a once-per-guest-frame dispatch across shorter host-present intervals without changing rendering or presentation.

| Controller argument | Explicit host environment | Meaning |
| --- | --- | --- |
| `--sqtt-buffer-mib 128` | RADV_THREAD_TRACE_BUFFER_SIZE=134217728 | Initial SQTT allocation per shader engine. |
| `--spm-buffer-mib 256` | RADV_CACHE_COUNTERS_BUFFER_SIZE=268435456 | Initial global SPM cache-counter ring. |
| `--instruction-se-mask 0x1` | RADV_THREAD_TRACE_INSTRUCTION_TIMING_SE_MASK=1 | Instruction timing on SE0; other enabled SEs retain wave/event data. |
| `--no-cache-counters` | RADV_THREAD_TRACE_CACHE_COUNTERS=0 | Omit the SPM ring and cache-counter stream while retaining SQTT instruction/wave tracing. |

For the narrow instruction-path check, append `--sqtt-buffer-mib 128 --instruction-se-mask 0x1 --no-cache-counters`. The SPM-size and no-cache-counter options are mutually exclusive.

Buffer options admit 1..4095 MiB, preserving positive aligned sizes within the driver's 32-bit byte field. The SE mask accepts a 32-bit decimal or prefixed integer. The exact explicit overrides are saved in controller state.json and the game run.json driver_trace map. All RADV_CACHE_COUNTERS settings join the existing host-only trace transfer, so Gamescope neither inherits these controls nor consumes the game's trigger. Inherited trace controls are removed before explicit options are applied.

## Exact installed-release source proof

The desktop uses Mesa 26.2.5. Selected files were read from the official release archive or its exact GitLab release tag, not inferred from newer development documentation.

- radv_physical_device.c:79–84: radv_spm_trace_enabled checks RGP mode and RADV_THREAD_TRACE_CACHE_COUNTERS (default true on GFX10+).
- radv_device.c:566–578: RGP initialises SQTT first; only the independent SPM predicate initialises SPM.
- tools/radv_sqtt.c:24–32,405–410: instruction timing defaults on, and the instruction-SE mask defaults to all bits.
- common/ac_sqtt.c:363–417: every enabled SE is still configured. Unselected SEs omit VMEMEXEC, ALUEXEC, VALUINST, IMMEDIATE and INST tokens only.
- tools/radv_sqtt.c:558–572: SPM setup/start is conditional, but SQTT start is unconditional. Lines 733–744 accept and emit an SQTT capture with no SPM trace.
- tools/radv_spm.c:108–111: the global ring reads RADV_CACHE_COUNTERS_BUFFER_SIZE, default 32 MiB. Lines 25–39 allocate it in VRAM and, on the dGPU staging path, an equal-size GTT staging buffer.
- common/ac_sqtt.c:708–757: initial SQTT storage defaults to 32 MiB per SE; overflow doubles it. tools/radv_sqtt.c allocates the full per-SE layout in VRAM and an equal-size GTT staging buffer on dedicated-VRAM devices.

Pre-sizing SQTT to 128 MiB increases diagnostic storage for every configured SE, plus layout metadata; reducing the instruction mask does not reduce that allocation. Enabling a 256 MiB SPM ring also allocates 256 MiB GTT staging on this dGPU path. Disabling SPM avoids those two SPM allocations and the counter-copy/decode work. SQTT capture still changes clock gating, inserts waits and copies trace data, and remains intrusive. A one-SE instruction sample is a reduced sample population, not a whole-GPU utilization measurement.

## Primary sources and local verification

- [Mesa exact-release RADV SQTT](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/tools/radv_sqtt.c)
- [Mesa exact-release common SQTT](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/common/ac_sqtt.c)
- [Mesa exact-release SPM allocation](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/tools/radv_spm.c)
- [Mesa exact-release physical device switch](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_physical_device.c)
- [Mesa exact-release device setup](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-26.2.5/src/amd/vulkan/radv_device.c)
- [Mesa current environment-variable reference](https://docs.mesa3d.org/envvars.html#radv-driver-environment-variables), corroborated against the release source above.

Python AST parsing succeeded for the three edited runner/controller files; controller --help completed before any host or device access; git diff --check passed. No game, Vulkan enumeration, profiler or compiler workload was launched for this change.

Selected source SHA-256 values:

- src/amd/vulkan/tools/radv_spm.c: 65500d90fc155cffac78b0f86655bde0f802d384c3ef71c99badfb30681e61df

- src/amd/vulkan/radv_physical_device.c: 468c0fee6c0e30350d7db084c4f34379ffdd22591d5ab874f488bcda0517a58d

- src/amd/vulkan/tools/radv_sqtt.c: bda70b0ff03ff6103c4b381b5e6b4f3e949807ff78c05fddf3ac1706d80d714a

- src/amd/common/ac_sqtt.c: 09b2c0b6a016e52cdd1fd6c518d052065dead65d9dfe087a04bd6bdae7761d25
