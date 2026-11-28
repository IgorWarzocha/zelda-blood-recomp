---
name: overlap-runtime-work
description: "Use when independent runtime work is serialised by discovery, locks, waits, batching or delayed progress notifications."
---

Distinguish known work blocked by ownership, unknown work awaiting discovery, completed work awaiting publication, and workers losing time to contention. For an apparent single-core limit, check per-thread CPU masks and sampled CPU time over the same workload interval. Separate physical affinity, process quotas, guest virtual cores and serial dependencies. More threads only help when useful independent jobs can reach them.

Once a serial ownership boundary is established, change the related discovery,
admission, execution and publication path together. Give parallel agents whole
handoff scopes, integrate compatible changes and validate the combined useful
throughput. Separate experiments are for design uncertainty or a real regression,
not a prerequisite for each lock or queue edit.

Split admission, execution and publication. Under the authoritative owner, return ready, pending on a named prerequisite, or accepted owned work. Retain the exact request, generation and resources. Release broad locks and scarce virtual cores during slow work, then revalidate mutable facts at publication.

Accepted work finishes or cancels exactly once. Keep a completed service result while reacquiring execution rights. Never repeat its side effect merely to resume the guest.

Bind a partially executed consumer to its original request occurrence and retained operands. Resume that continuation before trying a newly available fast path or fresh readiness classification. A completed first observation, pending readback or accepted side effect belongs to that occurrence until its decision finishes or is cancelled. Reclassifying the request must not abandon partial state or let a later request inherit it.

For repeated admission, retain a required request's place across retries so newly arriving work cannot starve it. Notify on permit return or priority changes, close the lost-wake race under the owner lock, and grant admission only after a fresh authoritative poll. Bound cancellation and external-pressure rechecks.

Pending needs a live progress route. Subscribe before the final readiness check or otherwise close the lost-wake race. An arbitrary try-lock miss is not pending work unless unlock can trigger retry. A notification grants attention, not completion or visibility. Avoid callbacks under wake locks that they can re-enter.

Check immutable executable readiness before expensive live staging. If jobs are discovered one at a time, preview bounded immutable records to expose independent compile keys. Keep a separate prediction cursor. Do not execute future guest operations, read speculative mutable state or pin live resources. Stop where effects cannot be modelled. An unused prediction's failure stays inert until an actual matching consumer needs it.

Batch fixed costs without joining unrelated lifetimes. Preserve per-item completion, cancellation and errors. For ordered batches, preserve the successful prefix and first failure: a short transfer may end inside an item, and later qualification must not overtake an earlier failure. Never retry partial side effects without a valid retry contract. Release ready consumers at valid command boundaries rather than extending an unrelated batch.

Admit parallel jobs against their whole resource lifetime. Low current RSS does not establish a safe future peak. Keep transport framing owned, drain bounded child pipes concurrently with exit supervision, and reap cancelled owned processes before releasing their resources.

Verify the whole consumer path as well as the changed edge. Removing one lookup from a broad owner can move the same wait to the next lookup. Separate the exact descriptor, mapping or source capability the consumer needs from execution ownership, preserving its original mutation and lifetime rules. Compare service time and waits per useful result over matched intervals, keeping overlapping actor envelopes separate. Worker count alone does not establish overlap. Compare caller CPU before dispatch, CPU inside jobs, join delay and publication over the same interval. High peak concurrency can cover only a small fraction of serial preparation. Move the ownership boundary around the expensive independent work, or retain unchanged products, before adding workers.

For an ordered queue gap, join the first accepted prefix to the actual head
dependency and its releasing producer. Many prepared fragments can all be
waiting on the same guest event. If notification is already prompt, follow
the producer's late signal rather than adding recorders or polling the suffix.

Carry the waiting consumer with its original physical receipt. A predicate
producer, predicate readback, scene slot and event signal can all wait on a
submission, but require different changes. The preceding issue-cut reason
identifies where work was submitted, not necessarily who now needs completion.
Join actual block origins before changing queue policy. An earlier preparation
finish is only a temporal bound until it is tied to the releasing dependency.

Parallel compilation needs one retained declaration and summary inventory.
Give each worker a private builder and compile context. Preserve per-unit linkage
and colocation promises when moving declarations earlier, then publish definitions
and relocation receipts in source order. Budget CPU separately from completed
output storage so a slow prefix bounds memory without retaining idle CPU credits.
Assign ordered work only after its storage credit exists, preserving a progress
route for every predecessor.
