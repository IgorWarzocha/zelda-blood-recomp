# Executed indirect C0 path before qualification

## Result

The current active native compute shader executes the conservative C0 data-read path. All 84 retained readonly C0 load sites have zero sampled hits; their mutable alternatives have 5,927 hits. This is actual executed-path evidence, distinct from installed pipeline metadata or scalar loads of renderer metadata. It provides a concrete baseline for a separately justified private indirect-bank qualification. It does not establish an FPS benefit or reproduce the older a982 shader's wait profile.

## Capture and identity

The controlled run used source `9cb43969` (the failing source plus failure-only ownership diagnostics), PID 1906527, and controller `20261123T035335.717155Z-rgp-controller`. The runner exited cleanly, retained all 12 requested captures, and restored the original automatic power policy. No retry or closing-pool marker was observed in this run; this does not resolve the intermittent earlier pool4036 failure. The capture uses 128 MiB SQTT storage per shader engine, instruction timing on shader engine 0, and no SPM cache counters. It is a diagnostic under profile_peak, not a normal FPS validation.

Only frame4378 was inspected here. Its file is `host_2026.11.23_03.56.48_frame4378.rgp`, 406,563,024 bytes. RGP reports a 58.961190 ms host-present interval, 16 queue submissions, 111 command buffers, 3,710 events and 42.25% idle time. That interval is not a complete guest displayed frame. The API hash filter was first verified using an actually listed pipeline. All four same-run a982 hashes returned no executed pipeline in this interval; the other eleven new captures were not searched.

The selected active pipeline is API PSO `4f9709948d5ad88d`, mapped by this run's `pipelines-1906527-0.tsv` to native compute artifact `3ca6f617b851c81a6c04a5735e8c51fa52e97c3176a4ca87a76354c16fb1445e`. The same game's installation and artifact-consumption records associate it with Source `e56708812c5f7f49139149397d651cec85e3764b64e7a0d77fbb89e407eeabef`, retained key `12d6eb8b29088e30b19a0e9b9746f2fc18c634fbb3dfe56c70f708b087b4f76f`. Creation/consumption alone are not execution evidence: the positive link is the RGP event using that exact PSO and the matching code object.

The current code object has `_amdgpu_cs_main` of 83,148 bytes, SHA-256 `d625c0ab6e2210925c898c8481da3aca5a40e5ce5464ba972f1d0d96855c92a3`. It uses 144 VGPRs, 108 SGPRs (128 allocated), no LDS or scratch, wave32, and theoretical occupancy of 10 of 16 waves per SIMD.

## Executed bank-data evidence

Event3480 is explicitly `vkCmdDispatchIndirect(2817, 1, 1)` and lasts 1,284.394 microseconds. The same pipeline's event3471 is `vkCmdDispatchIndirect(1200, 1, 1)`, 640.557 microseconds. Pipeline union duration is 1,924.951 microseconds. For event3480, RGP analyzed 69 of 8,451 waves (about 0.82%). Counts below apply to those sampled waves.

The ABI owner `ampere-spirv/src/interface.rs` defines `ROOT_CBUF_WORD=4` and `CBUF_IMMUTABLE=1<<31`. The root snapshot and immutable reader in `emit/native/root_snapshot.rs` and `emit/native/constants/immutable.rs` give the flag its current meaning. The actual ISA loads the C0 entry at root+0x10 into s12:s15: s12:s13 hold its data pointer, s14 its size and s15 its flag word. The sign test of s15 selects the readonly data arm. This distinguishes bank contents from the already scalar renderer-root loads.

| C0 offset | Flag-test hits | Readonly data opcode / hits | Mutable data opcode / hits | Following mutable wait |
|---|---:|---|---|---:|
| 0x1c0 | 69 | s_load_b32 / 0 | global_load_b32 / 69 | 308 clocks per hit |
| 0x1c4 | 69 | s_load_b32 / 0 | global_load_b32 / 69 | 314 clocks per hit |

All 84 flag sites were paired with their readonly and mutable load arms in the complete exported table. They total 5,927 flag tests, zero readonly data loads and 5,927 mutable data loads. The following C0 waits sum 4.94% of RGP's displayed instruction issue cost; all s_wait_loadcnt rows sum 5.73%. These sums use rounded displayed percentages, so they are approximate. The comparison instructions alone sum 0.19%; that is not the complete branch/extra-code overhead.

Host source ownership explains the flag state: this actual indirect compute route uses logically private Bank::Bytes C0, but its GPU argument patch marks the target mutable. It is not Bank::Guest simply because the flag is clear. The existing native copy updates dispatch dimensions before the compute consumer. Whether that private target can be readonly for this consumer module requires the producer, nonaliasing, synchronization and driver cache proof; this evidence commit changes no flag or barrier.

## Current activity and limits

RGP's selected-shader functional-unit chart reports VALU45.8%, SALU27.3%, VMEM3.2%, SMEM0.2% and LDS0%. These are this shader's activity statistics, not whole-frame GPU utilization. Metadata scalar loads account for SMEM activity while the C0 readonly arms remain cold.

The largest displayed issue-cost categories are s_cbranch_execz30.75%, v_cmp_eq_i32_e64 12.12%, v_cndmask_b32_e64 11.37% and s_or_b32 9.78%. These categories identify a different executed instruction mix from the earlier a982 wait-heavy dispatch; they do not by themselves prove that all branch work is avoidable or a whole-function dispatcher. No old 65.78% C3/C5 wait claim is transferred to this Source.

Two selected active graphics events had no instruction-sampled waves on the selected engine. That is a sampling limitation, not proof of no execution. No positive readonly bank-data path was established in this session. RGP was closed before handing the device back for further validation.

## Evidence and definitions

The controller's private analysis directory retains the complete instruction table, paired C0 sites, current code-object inventory, filter screenshots and branch/statistics screenshots. Raw ISA is not duplicated in this bounded receipt. The adjacent JSON contains exact identities, hashes and selected metrics.

AMD's [Instruction timing documentation](https://gpuopen.com/manuals/rgp_manual/events_windows/) defines hit counts, sampling scope, per-instruction issue latency, hidden latency and the instruction-cost denominator. The wait numbers above are issue intervals, not total shader-time fractions or independently measured fully exposed stalls. The [pipeline overview documentation](https://gpuopen.com/manuals/rgp_manual/overview_windows/) defines API PSO filtering and pipeline-duration aggregation. Installed code-object inventories remain insufficient to establish execution; the selected RGP events and sampled instructions establish the path here.
