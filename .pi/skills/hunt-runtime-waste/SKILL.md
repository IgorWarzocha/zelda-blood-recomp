---
name: hunt-runtime-waste
description: "Use for runtime performance investigation, implementation, review and integration."
---

Trace one delayed user-visible result from producer to observer. Name its real completion event. Submitted work, decoded pictures and host redraws are not displayed guest frames.

Find the first unexplained delay. Join request or frame identities across preparation, enqueue, execution and publication. Separate CPU service, waiting and runnable delay. Low GPU utilisation does not identify the missing producer. Nested wall spans cannot be added as CPU time.

At that delay, look for work the runtime has already done. Trace one recurring
call: what fact does its caller need, who last established it, and what changed
since then? Count preparations per logical operation. A command list seen only
once can still have its remaining writes resolved hundreds of times as replay
yields and resumes. Prefer carrying the existing result to making the rebuild
faster or adding a cache keyed on the whole list.

Trace hits and expected misses from the operation's entry. A hit can still
walk every binding to reconstruct its key. A speculative miss can scan the
catalogue to format an error the caller discards. Use a checked optional lookup
when absence is an ordinary outcome. Keep ambiguity and actual faults distinct
from absence, and keep detailed errors on required accesses.

Then look for other multipliers:

- Precise access information widened downstream into whole-resource work.
- General policies forcing CPU materialisation, fallback or global waits without asking what this consumer needs.
- Immutable data copied through ownership boundaries, including large inline wrappers.
- Workers starved by serial discovery or locks retained during slow work.
- Generated code expanding facts the compiler already knows.

Trace work performed for bound but unconsumed inputs: select the binding
versions required by actual consumers, retaining all alternatives when analysis
is incomplete. Binding alone is not proof of use.

Follow the implicated boundary into an applicable skill for proof reuse, GPU dataflow, concurrency or generated code.

A source-visible redundant copy or scan is enough to try a substantial reversible fix. Use targeted measurement to resolve uncertainty about frequency or the critical path, not as a prerequisite for every edit. Change the owning policy and every interface that would otherwise discard its benefit. Prefer a semantic class predicate over a scene, address or shader hash.

Before expanding prediction or a cache, join actual cold requests to the exact missing identity. A seen program can miss because a live resource count changed executable shape. Find the changing key field first; prediction hits and compiled candidates are not installed or executed work.

Predict the work removed and name the invariant and invalidation event that preserve correctness. Verify that the changed route actually executes. A path can activate often without reducing its owning phase; compare completed work, not just hit counts.

Separate removed work, measured subsystem cost and normal workload improvement. Match scene, cache state and loaded product identity. Keep diagnostics bounded and separate from acceptance. Check whether a capture changes ownership, sharing or execution paths; diagnose those effects separately from normal gameplay. A useful overhead cut can remain worthwhile when another bottleneck masks its FPS gain. Follow the remaining delay rather than repeatedly measuring the same win.

