# Static constant-bank specialization on captured Forest shaders

The static readonly-bank specialization removed the code and scratch expansion introduced by the per-load runtime branch in both matched fragment products. The native compute sample also proves that the admitted C0 bank executes scalar data loads. The shaders still contain substantial control flow and register pressure.

These facts qualify the captured implementation. They do not validate the later qualified-domain or publication changes being assembled at the clean cutoff.

## Workload and provenance

The scene-gated controller is `20261123T084342.776279Z-rgp-controller`. Its game run is `20261123T084343.284707Z-performance`, host PID 2438239, source `4d9e9199`. That source has the same runtime as `6a82f16f`.

Root confirmed Kokiri Forest before tracing. The retained confirmation image has SHA-256 `3af2aae9f058230bd83c263fb163665dd7d70e5fb217ed8473e34fc1cdaaafe2`. The controller retained three closed captures, exited successfully, and restored the original power policy.

The instruction evidence below comes from `captures/host_2026.11.23_08.47.36_frame5516.rgp`, 459,025,940 bytes. Capture used `profile_peak`, 128 MiB SQTT storage per shader engine, instruction timing SE mask 1, and no SPM cache counters. The earlier `083044` cohort showed the Load menu and is excluded from Forest execution evidence.

The target is RX 9070 XT, gfx1201, Mesa RADV 26.2.5. Analysis used AMD RGP 2.7.1.13 and RGA 2.15.0.30. The source-to-request-to-artifact-to-driver-PSO joins use the same-run pipeline map. Native code is extracted from the actual captures, not rebuilt for comparison.

## Matched fragment products

Both new graphics requests encode readonly mask `0x7`, covering C0, C1 and C2. Their other encoded specialization facts match their corresponding old requests. The schema and the new mask are the only request-payload differences.

| Source prefix | Form | Driver PSO | PS code bytes | Scratch bytes per wave |
| --- | --- | --- | ---: | ---: |
| `2e3f8c6b` | Before runtime flag | `f2bc15c456d35c0c` | 282,664 | 768 |
| `2e3f8c6b` | Runtime mutable/readonly branches | `f3877d72169f04f0` | 317,012 | 1,280 |
| `2e3f8c6b` | Static mask | `811687ab51485be2` | 279,144 | 768 |
| `e165769e` | Before runtime flag | `a01e1754a72a4de2` | 342,868 | 2,560 |
| `e165769e` | Runtime mutable/readonly branches | `65458346af6a46f6` | 375,456 | 2,816 |
| `e165769e` | Static mask | `f9385a89a3fb67e9` | 337,748 | 2,560 |

Every product in this table uses 256 VGPRs, 108 SGPRs, wave32 and no LDS. Scratch is the driver-reported `scratch_bytes_per_wave`, not a per-thread value. Exact source, request, artifact and executable hashes are in the companion JSON.

The static products also remove the added spill-related instruction growth.

| Source | Instruction | Before flag | Runtime branches | Static mask |
| --- | --- | ---: | ---: | ---: |
| `2e3f8c6b` | Scratch loads / stores | 17 / 6 | 21 / 10 | 17 / 6 |
| `2e3f8c6b` | `v_writelane` / `v_readlane` | 40 / 328 | 310 / 829 | 42 / 336 |
| `2e3f8c6b` | `s_cmp_lt_i32` | 9 | 277 | 9 |
| `e165769e` | Scratch loads / stores | 29 / 19 | 31 / 21 | 29 / 19 |
| `e165769e` | `v_writelane` / `v_readlane` | 37 / 461 | 63 / 698 | 39 / 469 |
| `e165769e` | `s_cmp_lt_i32` | 9 | 294 | 9 |

These are static instruction counts. They establish removal of the observed expansion. They do not assign an elapsed-time saving to each instruction.

## Reached fragment path and remaining register pressure

The exact `e165769e` PSO appears in 387 events with 3.441359 ms of event-time union in this captured interval. Event 929 is `vkCmdDrawIndexed(2121,1,0,0,0)`. RGP analysed five pixel-shader waves for that event.

All five sampled waves reach the domain branch at PC `0x9fe8` and its qualified fast fallthrough at `0x9fec` and `0x9ff0`. The whole-dispatch fallback starts at `0x25d94`. That entry is absent from the reached PC population.

RGA still reports a postallocation maximum of 256 live VGPRs. One identified maximum is at `0x493e4`, a dispatcher selector in the fallback. That PC is also absent from the five sampled waves. The captured shader retains its whole-function register allocation even when these waves take the fast arm.

This is direct evidence for investigating whether an original host admission proof can omit the fallback from qualified products. It does not establish that the fallback is the only source of register pressure. RGA's postallocation liveness does not quantify preallocation pressure, and this sample does not prove the branch choice for every draw.

The `2e3f8c6b` PSO appears in 23 events with 6.226219 ms of event-time union. Event 626 has 677.236 microseconds of duration, 677.208 microseconds of work duration, 10,134 PS waves and 44 primitive waves. RGP reports theoretical PS occupancy of 5 out of 16. The inspected events did not provide instruction timing for that PS under the selected shader-engine mask. No dynamic domain-arm conclusion is made for this source.

## Exact compute C0 qualification

The selected compute Source is `e56708812c5f7f49139149397d651cec85e3764b64e7a0d77fbb89e407eeabef`.

The historical `NVNCOMP1` recipe stores source and descriptor facts but omits the readonly-bank mask. That recipe alone cannot authenticate mask 1. The captured frozen typed projection was reconstructed using its original codec and device policy. It reproduced the logged mask-0 compilation key exactly. Changing only the encoded mask to 1 located an existing checksummed artifact. Its SPIR-V fingerprint joins the current pipeline map and captured PSO `8b4ca300cd85c376`. The companion JSON records both keys and the artifact fingerprint.

| Form | CS code bytes | `s_load_b32` | `global_load_b32` | Per-load flag comparisons |
| --- | ---: | ---: | ---: | ---: |
| Before flag, byte-identical to current mask 0 | 80,160 | 0 | 86 | 0 |
| Runtime mutable/readonly branches | 83,148 | 84 | 86 | 84 |
| Static mask 1 | 80,080 | 84 | 2 | 0 |

All three compute products use 144 VGPRs, 108 SGPRs, wave32, no LDS and no scratch. RGA reports a postallocation maximum of 135 live VGPRs.

The exact mask-1 PSO appears in two events with 2.057309 ms of event-time union. Selected event 3825 is `vkCmdDispatchIndirect(3128,1,1)`. RGP analysed 80 waves.

Of the 84 static C0 scalar-load sites, **61 sites have nonzero sampled hits, totaling 7,136 instruction hits**. The executed address flow comes from the C0 root and reaches `s_load_b32` data loads. The runtime bank-flag arms are absent. Bounds checks remain.

This closes the activation question for a materially executed native compute product. Instruction hits are not dispatches or guest frames. Rounded per-instruction percentages and different sample populations do not establish an elapsed-time speedup.

## Limits and next validation boundary

One RGP host-present interval is not a whole guest frame. Event unions above describe only the retained interval. Instruction timing covers the analysed shader waves, not every wave in the draw. The `profile_peak` diagnostic cannot serve as a normal automatic-policy FPS comparison.

The last ordinary accepted static-mask run remains `081824`, at 2.154314185 FPS. Root owns that run's visual, clock, compilation and FPS qualification. The later qualified-domain and publication implementation batch was not present in these captures and still requires game validation.

Raw RGP files, guest requests, ELFs, disassembly and full instruction tables remain private. This receipt includes only bounded identity, resource and activation facts. The owned RGP viewer was closed at the user's requested cutoff.

## Sources and retained analysis

- [AMD RGP event and instruction-timing documentation](https://gpuopen.com/manuals/rgp_manual/events_windows/).
- [AMD RGP ISA view documentation](https://gpuopen.com/manuals/rgp_manual/isa_view/).
- [AMD RGA disassembly view documentation](https://gpuopen.com/manuals/rga_manual/disassembly_view/).
- Exact Mesa 26.2.5 `layers/radv_sqtt_layer.c` copies `shader->config.scratch_bytes_per_wave` into the RGP shader record.
- Private metadata under `zelda-rust-worktrees/dirty-authority/build/diagnostics/20261123-gpu-regression-private`: `static-mask-captures-code-inventory.json`, `static-mask-source-joins.json`, `static-mask-compute-source-joins.json`, `static-mask-fragment-live-summary-private.json`, `e165-event929-instruction-summary-private.json`, and `e567-event3825-summary-private.json`.
