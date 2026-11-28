# Independent exact shader preparation

## Shared producer ownership

Discovery loads warm products and submits cold candidates as owned
`ExecutableRequest` values to the shared artifact workers. Source declarations, device
projection, exact specialization and canonical executable identity remain on
that request. No guest resource or mutable operand enters the queue.

The shared owner has three priorities:

1. Required flights promoted by their original ordered consumers.
2. Other admitted live stage requests.
3. Exact optional previews, bounded to 96 waiting requests.

Promotion moves the original queue entry. It does not nominate a second job,
clone a producer or replace a readiness receipt. A preview whose consumer arrives
while it is being admitted is still visible to that consumer's promotion.
Admission refusal occurs before creating a new flight, so a required consumer
cannot inherit an optional capacity error.

Every optional cold job obtains the existing physical compilation permit before
leaving the queue. One worker accepts live demand only. This keeps a lane available
when unrelated optional compilers have already entered calls that cannot be
preempted. Surplus live lanes retain their previous physical admission requirement.
Permit acquisition holds no queue lock, then rechecks the original head and
priority before claiming work. Completed workers notify the same queue after
releasing their permit.

The producer publishes directly to the existing `Flight`. Cancellation removes
all queued priorities under the queue lock and drops their producers outside it,
so awakened consumers cannot reenter a held queue owner. Entered optimizers still
use the original cancellation and child cleanup contract. A partial thread spawn
retains the usable cohort. Failure before the first lane exists does not cancel
the shared required owner. A single surviving lane does not start optional lead.

The weak canonical flight index reclaims expired entries once per 128 new
producers. It retains no strong artifact, source or flight owner.

## Consumer and pipeline boundaries

`StagePackets` continues to retain each original invocation and exact readiness
receipt. Ordered capture verdicts precede native packet faults. `Pending::resolve`
still qualifies the checked executable against the current device and creates
the exact live stage layout. Neither a preview nor executable equality lends
descriptor, mapping, argument or completion authority.

Compute and graphics PSOs use the shared `DriverWork` cohort described in
[first-needed pipelines](startup-pipeline-demand.md). This downstream owner
retains pending pipelines, physical admission and ordered issue promotion.

Native metadata preparation carries one `PreparedMetadata` result slot
from capture through its late consumer. Its required queue promotion and nested
inline fallback avoid waiting for children behind the same worker cohort. These
contracts remain separate from shader executable admission.

To measure useful lead, join candidate keys to actual demand on cold area entry
and measure the remaining shader and driver waits. Queue admission and warm
candidate counts do not prove that a ready prefix advanced.
