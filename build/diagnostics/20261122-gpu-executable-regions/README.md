# Retained native GPU draw regions

The forest now reuses recorded native draw bodies from resident generated-command storage. This is an active architecture change, but it has not improved displayed throughput. The final matched normal run reached **2.2507 FPS**, against **2.2934 FPS** for the existing baseline. A single comparison does not establish a persistent regression or a speedup. The 60 FPS gameplay target remains unmet.

The final normal build was source **fae3f58cbc3da4292fff1b8d41a11a142addd2ee**. Later commits only add these receipts, ownership guidance and diagnostic wording. The normal run exited 0, its source remained unchanged during capture, and one existing final image showed recognisable settled Kokiri Forest with Link, Saria, terrain, buildings and HUD intact. Movement, audio and physical scanout were not accepted from that image.

## Measured result

Normal FPS uses genuine guest-present completion endpoints inside input-complete +77 to +107 seconds, before causal tracing. Both runs used the same scene route and FSR profile, with automatic device power policy and no GPU operation profiling. Detailed host and native-guest identities are in the normal receipts.

| Measure | Baseline | Final |
| --- | ---: | ---: |
| Completed display intervals in normal timing window | 67 | 66 |
| Time between selected completion endpoints | 29.2140 s | 29.3237 s |
| Normal displayed FPS | 2.2934 | 2.2507 |
| Physical native programmes per displayed interval in the causal window | 629.41 | 634.68 |
| Aggregate native recording wall work per displayed interval in the causal window | 28.798 ms | 32.787 ms |
| Median device-wide GPU activity in the normal window | 49% | 50% |
| Median device-wide memory activity in the normal window | 3% | 3% |
| Median sampled power in the normal window | 26.5 W | 25 W |
| Median sampled memory clock in the normal window | 456 MHz | 96 MHz |

The work comparison uses the first 22 consecutive completed guest-display intervals from each causal capture. Captured work is separate from normal FPS. Wall spans can overlap, and their sum is not a serial frame budget. Activity percentages are not achieved bandwidth or wave occupancy.

In the final common work window:

- 1,829 generated regions contained 8,030 draws out of 53,838 candidates, or **14.92%** coverage.
- **1,781 bodies reused their native primary command buffer**, and 48 were recorded. That is **97.38% reuse among generated bodies**, with zero identity mismatches.
- All 1,829 regions used the retained aggregate-query path.
- There were 44,648 singletons, 4,162 fixed-state cuts, 324 dependency cuts and 836 unsupported-argument declines. These counters describe different events and must not be summed as disjoint draw classes.
- The selected window had zero generated predicate copies. That branch is implemented but was not exercised here.
- Sample reports remained about 1,839 per displayed interval. The larger ordinary path and fresh issue/admission work remain substantial.

These counters describe accepted command occurrences within original completed-display endpoints. They do not establish that every draw completed or that a predicate was true.

## Command-buffer tradeoff

A physical Program containing R retained generated bodies currently owns R+1 fresh admission/output segments plus R cached primary bodies. That gives 2R+1 primary command buffers, preserving the original operation order.

The observed command-chain totals were:

| Counter | Count | Meaning |
| --- | ---: | --- |
| Original programmes | 21,007 | Physical Program arguments at Device::submit entry across all submission paths |
| Issued programmes | 21,782 | Owners after applicable image initialization, trace cuts and query-ledger reductions |
| Primary commands | 25,440 | Flattened command chains, before diagnostic probes and later fault/epoch auxiliaries |
| Generated primary commands | 1,829 | Retained draw bodies among those commands |
| Diagnostic probe commands | 0 | Additional endpoint markers |

The arithmetic is **21,782 + 2 x 1,829 = 25,440**. This is 3,658 additional primary command buffers within the existing submissions. It does not represent 3,658 extra queue submissions. The 775 inserted Program owners cannot all be labelled query reductions without a separate breakdown.

Repeated draw-body recording is removed on reuse, but total recording wall work did not fall. This pass does not establish a net CPU or GPU time saving.

## Ownership changes

The logical device explicitly enables supported device-generated commands and dynamic vertex binding stride. Compact records use the existing descriptor-heap push-data ABI and carry current stage roots, vertex/index views and draw arguments. Compatible layouts and installed graphics pipelines remain retained. Unsupported inputs and real state/dependency boundaries use the original ordered native path.

Argument, shadow, preprocess and estimated native storage share a 64 MiB idle budget. Slots remain exclusively leased until physical completion. Matching native variants are preferred, and interleaved fixed states retain separate completed slots while budget permits. The final whole-process receipt recorded 57,904,960 idle bytes and no evictions.

Each retained draw body owns an independent physical query slot. Current result leases still pass through the original semantic ledger, consuming preceding results before a reused slot is reset. GPU completion alone does not establish result consumption. The physical query owner avoids a Context retention cycle.

Fresh ordered segments preserve current resource admission, reports, timestamps and copies. Conditional rendering can use an ordered GPU copy into a stable predicate word in the stream prefix. This keeps changing predicate-arena offsets out of the fixed body identity.

An initial implementation only retained whole pure programmes and achieved zero native body reuse in the forest. The mixed-command-chain ownership change removed that restriction. The intermediate receipts remain because they explain the design decision and validation boundaries.

## What the GPU supports and what remains unused

The actual device is RX 9070 XT, RADV GFX1201, Mesa 26.2.5-arch1.1, Vulkan 1.4.354. See the [capability audit](capability-audit.md) for physical support, logical enablement, source routing and primary references.

The application's native graphics, compute and presentation currently share one graphics queue. The driver exposes four additional compute queue slots which the application does not create. That is a concrete unused application facility, not proof of idle hardware engines. Graphics and compute can share shader cores, and RADV may internally use multiple hardware queues.

The DGC graphics execution mask is broad, while its pipeline-binding and shader-binding masks are compute-only on this driver. Graphics generated regions therefore keep an installed compatible pipeline. Ordinary recorded graphics pipeline changes still work and can execute without a CPU round trip between draws.

Descriptor heaps, buffer device addresses, native FP16, mesh/task paths, cooperative-matrix FSR and GPU ASTC decoding already exist in the current path. Native ASTC texture support is absent on this GPU. Enabling a named feature does not establish that it improves this workload.

Fresh immutable texture uploads and ASTC decode are candidates for compute overlap, after scratch ownership and actual producer dependencies are carried across queues. Private postprocessing has separate history and image ownership requirements. Video engines are unrelated to ordinary scene rendering.

## Remaining boundary and next diagnostic

The full-process generated helper received 16,557,348 bytes and wrote 16,469,904 bytes. Changed-record comparison currently avoids little publication traffic. Fresh stage packets still materialize physical roots on each invocation. The [driver-input audit](driver-input-audit.md) identifies the original stage-site owner, repeated C0 inputs and the limits of replacing them with native BaseInstance. A shader-only rewrite would leave much of the CPU publication and copying alive.

The next coordinated runtime replacement should retain the original stage site's physical publications, native bindings and mutation/mapping/descriptor receipts. Changing invocation operands should remain compact. Stable source ownership must survive through preparation and issue, with real alias, write and CPU-observation boundaries preserved.

The [hardware profiling receipt](hardware-profiling.md) identifies a separate measurement route. This installed driver does not advertise VK_KHR_performance_query, but it contains RADV's integrated RGP/SQTT capture support. A compatible RGP analyser was not found in the checked installed locations. A bounded RGP capture can investigate actual wave occupancy, memory traffic and stalls once analysis is available. Capture adds trace storage, bandwidth and idle boundaries, so its timing must remain separate from normal FPS.

## Validation limits and retained evidence

The command-chain validation run loaded the actual Khronos layer and exercised 802 native body reuses. It reported no new message IDs against the initial generated-command validation run. Existing shared missing-vertex-input and other validation errors remain. This is not a globally clean Vulkan validation result.

The layered run used source 946f0d32, before the final idle-slot variant-selection policy fix. It continued presenting to its configured deadline, then recorded exit -6 after compositor and Wayland shutdown. The final normal run used fae3f58c and exited 0.

No synthetic tests or test scaffolding were added. Scoped host builds and real game captures supplied the validation. Raw game inputs, images, shader artifacts and traces remain private. The public files contain bounded aggregate receipts and image hashes.

Start with [evidence.json](evidence.json), [normal-final.json](normal-final.json), [generated-final.json](generated-final.json), [work-final.json](work-final.json) and [validation-chain.json](validation-chain.json). The comparison and initial receipts preserve the earlier failed retention boundary without presenting its timing as the final result.
