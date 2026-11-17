## Why

Each native global binding plan allocates another vector to filter logical ranges and another to collect merged physical bindings. Both inputs already have exclusive vectors owned by the current invocation.

## Change

Filter the existing range vector with the same ordered predicate. Compact the sorted mapped bindings into their own prefix, preserving merge operands, errors and the unread suffix, then run the original final sort.

All mapping, permission, source, residency, fault and completion checks remain on their existing paths. No cache or new observer is added. The change removes two extra containers and their element-transfer passes when populated; empty vectors may not allocate.

## Validation

Frozen Build42 (`39090080b86fa59951a4216eb47e2e6333974523`) built successfully and includes this source plus PR220's diagnostic capture extension.

Root-controlled normal Run44 used ordinary image paths with no CPU sampler, active causal capture, phase profiling, frame dump or image journal:

| Scene | Observed period | Interior meter samples | Median | Range |
|---|---:|---:|---:|---:|
| Options | 72.981 s | 70 | 42.6 FPS | 35.5–45.3 |
| Title | 65.284 s | 63 | 74.6 FPS | 71.7–75.6 |

Every Options sample was below 60. These are the existing rounded, overlapping two-second guest-present meter readings, with boundary lookbacks excluded; they do not establish exact per-frame stability, scanout or A/V synchronization.

The forest still rendered a white world/player. After the root-owned SIGTERM, Run44 recorded `graphics: Argument` and exited 1. The incident does not identify its throw site. A separate source audit found a cancellation path that can lose a deferred publication's reservation before completion; all 13 audited ownership/reporting files predate this PR. That is a candidate explanation, not proof that the Run44 error was unrelated. The failure remains recorded and is being investigated separately.

A later Options-only CPU-sampling run on the same frozen binary (Run46) completed its 20-second capture and root-owned stop with exit 0. It is diagnostic evidence, not a normal FPS comparison or a forest test.

Source review checked the prefix invariant, original predicate/error order and plain metadata ownership. Formatting and `git diff --check` pass; the sole changed Rust file is 228 lines. No synthetic test was added.

## Measurement limits

Run37's logical-plan owner took 1.330820 seconds over 40 seconds of Options, inclusively. That is context, not a measured saving. Allocation activation was not counted separately, and these runs do not isolate this change's performance effect. Neither stable 60 FPS, A/V synchronization nor correct forest rendering is claimed.

Bounded source and actual-run evidence is in `build/diagnostics/inplace-global-binding-plan-20261117/`. The shutdown ownership audit is checkpointed at `ff82a2f1c3f85f3ede550b85f2b43b0b10eb3991`.
