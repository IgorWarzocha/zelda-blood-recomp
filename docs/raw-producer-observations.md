# Raw producer observations

## Source changes

Blocked raw readers can observe an exact prefix after copies, fills, shader buffer writes and reports. The old nomination admitted only aligned 16-byte report outputs. The current source keeps a lazy interval index over the original allocation owners, accumulated writes and final readers. No index is built for sources without actual observation demand, and later demands query its retained intervals.

Native linking retains the complete demanded fragment. Actual bound launches, injected alias transfers and fused tails qualify its final position. Later touches revoke an earlier cut even when they only read the bytes. All covered fragments in one programme can share its last qualified cut. That cut resolves pending reports and guest dependencies and closes rendering before the prefix fault snapshot and host release.

At submission, retained effects identify the last physical programme touching the fragment. An interior cut can expose it before that programme's suffix. An existing programme endpoint can expose it before unrelated later programmes, including when the last programme only reads bytes written earlier in the same accepted batch. Both paths require full original writer coverage. They use the existing native marker or exact Vulkan timeline point in the same queue call and retain physical owners through the complete tail.

Generated draw regions stop at a required interior cut and remain available on either side. A whole tape, including the exact-source replay shortcut, cannot swallow a requested cut. Terminal or disqualified nominations retain ordinary tape eligibility. Conditional bodies use the same conservative may-touch intervals. The host's original skipped-write preservation and the native gate still decide the actual bytes.

Tape selection retains its original `Input`, `Identity` and exact-source paths. Equal sealed source occurrences without live replacements can return before rebuilding `Input` or `Identity`; `tape_exact_source_replays` continues to count that shortcut. Current mapping, alias, material and fault qualification remains at its existing owners.

Ordinary generated runs and retained tapes publish original root, heap and draw fragments through a checked cursor over each slot's retained shadow. Only changed fragments are copied. Ordinary rows preserve the count/predicate header; the separate count write leaves the ordered GPU predicate untouched. Both routes require exclusive unissued or physically retired storage.

Tapes substitute private root and ordinal operands before byte comparison. Changed payload is still published; only changed final explicit tokens invalidate completed preprocess work. `nvn_tape_fragment_changes` reports observed rows and actual token-stream bytes written for root, heap, vertex, index and argument fragments, by explicit/implicit mode. Refs #354; [tape selection](../nvn/src/program/tapes.rs), [exact-source replay](../nvn/src/program/tapes/exact.rs), [native argument actions](../nvn/src/generated/tape.rs), [shared publication](../nvn/src/generated/storage.rs).

Conditional shape qualification now belongs to the immutable Source. A successful shape or permanent operation decline is retained once. Current mappings, upload completion, selected materials and initialized target contents still qualify each invocation. Removing the unrelated 128-operation cutoff lets larger supported bodies use the original device operands. Guest barriers retain their original positions while actual draw, dispatch, clear, buffer-copy and fill actions remain gated.

## Checklist ownership

These are source implementation facts, not desktop acceptance. No game run or FPS result is asserted here.

| Checklist ideas | Implementation evidence | Remaining original-workload qualification |
| --- | --- | --- |
| Echora resident report operands and reports/visibility | `guest_memory/predicate.rs` keeps device words resident. `program/outputs` resolves reports at the consuming comparison. `predicate.rs` keeps the original two 64-bit operands and native conditional actions. | Join reached report destinations, actual conditions and visible draw/clear results. |
| Echora conditional bodies | `program/predicate.rs` retains immutable shape and admits independent barriers without a size cutoff. Exact buffer writes use conditional compute. Current target and raw preservation remain mandatory. | Identify reached image-transfer, query, event, nested or multi-programme declines. These still require their original CPU decision where no equivalent device action is qualified. |
| Echora retained outcome/proof and small CPU reads | `fault.rs` retains the prefix verdict. `host_observation.rs` retains exact point completion. `guest_memory/predicate.rs`, `raw_words.rs` and `coherency/fault_release.rs` retain observations only under their original writer, pool, generation and release identity. | Exercise concurrent CPU stores, backing replacement and repeated small reads with unchanged and changed owners. |
| Echora in-batch observations and exact completion, Fritchii readback at the true producer | `program/observation` now indexes all known raw producers and final readers. `device/submit/observations.rs` selects interior or existing programme boundaries while retaining prefix faults and full tail ownership. | Join copy, fill, shader and report producers to actual CPU consumption and subsequent suffix execution in settled Forest. |
| Echora invalidation/owner release | Existing authority mutation revokes overlapping releases before a new writer is admitted. `coherency/publication` commits ready raw pages without the SDK owner and retains original asynchronous work across a blocked commit. | Confirm no stale publication across remap, image/raw conversion, failed submission or finalisation, and measure remaining broad-owner hold time. |
| Fritchii blocked queue to actual producer and exact event identity/publication | Existing `schedule/event_demands.rs` nominates exact blocked words for issue cuts. `schedule/events.rs`, `coherency/events.rs` and `device/submit.rs` preserve SET/ADD positions, wrap comparison, backing and prefix verdict. Deferred CPU ADD retains its original word and returns after one successful atomic. | Resolve host queue identities for the Forest Q2 to Q1 route and join the releasing atomic through acceptance to consumer resume, including remap and faults. Causal preparation priority remains open; the optional queue-ID policy does not establish that route. |
| Fritchii batch ready submissions | The original `SyncPlan` binds each native prefix in one ordered walk and drains accepted occurrences only after full qualification. `schedule/issue.rs` retains exact waits; `device/submit.rs` passes compatible wait/signal groups in one queue call. Raw cuts stay within that call. Refs #354. | Count driver calls, primary commands, prefix release latency and completed work in the same interval. |

## Conservative boundaries

A native reader that returns at the end of a full fault window can request a larger transfer from its current producer. Only a contiguous mapped raw range best read by DMA qualifies. Keep the same guard generation, accepted writer, complete pages and queued-neighbour boundary. Actual faults trigger the transfer; mapped invalidation alone does not. Record bytes separately from queue trips when checking a sequential consumer.

Scene bodies, opaque imported storage, initialization/seed companions and diagnostic capture retain the original full-tail path when their complete effects cannot be represented. Unmapped and converted bytes retain canonical acquisition/readback. A source-relative nomination grants no byte authority and never certifies completion. Publication still rechecks the original mapping, writer, guard generation and exact covering release under its normal owners.

An early observation does not free or recycle programme, query, image, buffer or generated-command storage. The final physical receipt continues to own all of it. A later suffix fault cannot replace the earlier prefix verdict, and failed queue acceptance publishes no successful point.
