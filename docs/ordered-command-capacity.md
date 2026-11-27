# Ordered command capacity

The host limits separate the mixed launch window, sealed source size, physical
fusion groups, outstanding recording jobs, ready issue prefixes and optional
shader-data publications. They do not express NVN command or control memory
limits. At a full recording window, an ordinary offer consumes the oldest
result. The issuer records a final independent group inline and then consumes
the older results in order. Ready results are consumed in order at any
occupancy. The queue issuer flushes at the existing dependency cuts even
when the batch is small.

## Admission and retirement

- **Host submission.** Protect a preparation head for each outstanding queue incarnation. Shared successor credits respond to headroom without throttling protected heads. Same-incarnation waiters retain order and park without admission, metadata or device ownership.
- **Preparation.** Recording, metadata and upload initialisation share an adaptive speculative budget. Byte debt bounds queued upload initialisation separately from allocated backing. A required consumer promotes its exact producer or admits its retained unstarted job ahead of speculation. A metadata consumer can use its inline path at the ordered head when it still cannot obtain credit. When ordered issue claims an unstarted encoding, it removes that exact inbox wrapper and returns its speculative credit outside the queue lock. The same original result slot still completes and is consumed in order.
- **Command storage.** Recycle a buffer after its own retirement. A lane can borrow a wholly idle, exclusive command pool. A live pool cannot move, and a cache bound does not cap in-flight use.
- **Submission and present.** Publish ready prefixes at dependency cuts. The issue limit is evaluated at prefix boundaries, and standalone sources can exceed fusion bounds. [Native present admission](present-admission-ownership.md) and host transport share the existing four-present bound, with one credit through each actual display callback or failure. Guest texture reuse follows its own copy receipt. A physical WSI slot is reused only after its own completion. If none is free, wait on the earliest outstanding ticket.
- **Storage pressure.** Admission and allocation growth share a logical-device sample of host and local-memory headroom. Reclaim idle upload, descriptor and buffer backing across owners without nested allocator locks. Detach first, destroy outside the lock, then retry the allocation. Accepted jobs and live leases survive budget changes. Allocation and real last-consumer completion remain authoritative.
- **Mutation and shutdown.** An accepted sync action owns its immutable issue. Replacing a lookup or wrapper need not drain unrelated preparation. Backing remap, retirement and device mode changes preserve their actual mutation barriers. Serialize intake close and the stop marker with reservation acceptance, then release that order before joining the issuer and cancelling unissued work.

## Diagnostics

Read `nvn_command_window` for capacity waits, occupancy and source seals.
Each accepted batch reports `terminal_recorded` in `nvn_link_recording`. An
offered terminal group records either `worker` or `issuer_claim` from its
original result slot. An inline recording names its reason. `inline_full_window`
counts the terminal fallback separately from the ordinary `full_window`
counter. A seal with no pending group reports `no_pending`, including when a
scene or window already required ordered recording on append.

Individual `nvn_ordered_encoding` rows with an ordinal identify the seal's
group with `terminal=true`. Use their recording intervals and the original
planning interval to measure overlap. The accepted batch sums recording
service across groups. Its byte peak is the estimated concurrent recording
input allocation owned by outstanding entries. It excludes shared sources
and resources, and some previously admitted inputs can already be encoded.

For D32 alias transfers, `nvn_tile_alias_window` pairs each native plan's
`route_id` with every accepted execution of that recording, including reuse.
The command capacity report sums selected copy bytes and dispatch counts for
acceptances inside the display window. Its completed subset requires an
observed `nvn_graphics_transfer_retirement` on the same timeline at or beyond
the accepted batch before the window ends. An unknown plan stays in
`missing_plan_details`. Copy byte totals describe the issued regions.

Keep the D32 route IDs and cost report through the next desktop Forest
qualification. Compare the same recurring backing shapes for retired
old-image copy-in, copy-out and dispatches alongside alias CPU time and the
Q1 SET to Q2 EQUAL chain. Once that comparison resolves the route cost,
remove the IDs from planning, recording and submission, and remove the
D32-specific reader.

The native queue owner stamps the successful renderer submission once.
Command-chain, D32 execution and terminal recording rows carry that same
`accepted_ns` and timeline, even when several rows are emitted after a
display boundary. Historical rows without both fields retain emission-time
totals, identified by `legacy_receipt_rows_by_emission`. They cannot qualify
the accepted-window recording or physical-completion counts.

Read `nvn_recording_credit_budget` and `nvn_recording_queue_capacity` for speculative credit and queue pressure. Join required-producer promotion and admission to ready publication, accepted issue and retirement. Check memory pressure against actual reserved and leased backing. Upload initialisation debt counts neither physical allocation nor traffic. Count completed displays and physical receipts to establish throughput. A trace without observed saturation cannot qualify the pressure path.

An `edge=claimed` event names an exact queued wrapper removed after the issuer took its original job. Previously these no-op wrappers occupied worker turns and speculative credits until a worker reached them. Promotion retains the original ticket so a later claim can remove a required entry as well as a speculative one.

| Ownership race | Result |
| --- | --- |
| Issuer takes the job while its wrapper remains queued | Remove that ticket and drop the empty wrapper and queue credit outside the mutex, then execute and consume the original result. |
| Worker dequeues the wrapper, issuer takes its job before the worker does | The ticket is no longer in either queue. The worker observes an empty claim and returns its own credit. The issuer alone executes the job. |
| Worker takes the job first | The issuer finds no local job, promotes once if still relevant and waits for the same original result slot. It never removes or cancels entered work. |

This source change removes transport and accounting waste. The Echora capacity/backpressure and Fritchii producer-capacity rows still need an original-workload run joining protected heads, required producers, accepted work and real retirement under pressure.
