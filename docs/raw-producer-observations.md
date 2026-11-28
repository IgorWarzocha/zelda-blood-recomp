# Raw producer observations

## Selecting an observation cut

Blocked raw readers can observe an exact prefix after copies, fills, shader buffer writes and reports. The Source keeps a lazy interval index over original allocation owners, accumulated writes and final readers. It builds the index only for actual observation demand and retains it for later queries.

Native linking retains the complete demanded fragment. Actual bound launches, injected alias transfers and fused tails qualify its final position. Later touches revoke an earlier cut even when they only read the bytes. All covered fragments in one programme can share its last qualified cut. That cut resolves pending reports and guest dependencies and closes rendering before the prefix fault snapshot and host release.

At submission, retained effects identify the last physical programme touching the fragment. An interior cut can expose it before that programme's suffix. An existing programme endpoint can expose it before unrelated later programmes, including when the last programme only reads bytes written earlier in the same accepted batch. Both paths require full original writer coverage. They use the existing native marker or exact Vulkan timeline point in the same queue call and retain physical owners through the complete tail.

Generated draw regions stop at a required interior cut and remain available on either side. A whole tape, including the exact-source replay shortcut, cannot swallow a requested cut. Terminal or disqualified nominations retain ordinary tape eligibility. Conditional bodies use the same conservative may-touch intervals. The host's original skipped-write preservation and the native gate still decide the actual bytes.

Tape selection retains its original `Input`, `Identity` and exact-source paths. Equal sealed source occurrences without live replacements can return before rebuilding `Input` or `Identity`; `tape_exact_source_replays` continues to count that shortcut. Current mapping, alias, material and fault qualification remains at its existing owners.

Ordinary generated runs and retained tapes publish original root, heap and draw fragments through a checked cursor over each slot's retained shadow. Only changed fragments are copied. Ordinary rows preserve the count/predicate header; the separate count write leaves the ordered GPU predicate untouched. Both routes require exclusive unissued or physically retired storage.

Tapes substitute private root and ordinal operands before byte comparison. Changed payload is still published. Only changed final explicit tokens invalidate completed preprocess work. `nvn_tape_fragment_changes` reports observed rows and actual token-stream bytes written for root, heap, vertex, index and argument fragments, by explicit or implicit mode. See [tape selection](../nvn/src/program/tapes.rs), [exact-source replay](../nvn/src/program/tapes/exact.rs), [native argument actions](../nvn/src/generated/tape.rs) and [shared publication](../nvn/src/generated/storage.rs).

The immutable Source retains a successful conditional shape or a permanent operation decline. Current mappings, upload completion, selected materials and initialised targets still qualify each invocation. Guest barriers retain their original positions while draw, dispatch, clear, buffer-copy and fill actions remain gated. Declined actions keep the original CPU decision.

## Owners

- `program/observation` indexes raw producers and final readers. `device/submit/observations.rs` selects interior or programme-boundary cuts inside the original queue call.
- `program/outputs` resolves reports at the consuming comparison. The native gate retains the original two 64-bit operands. Exact buffer writes use conditional compute.
- `fault.rs` and `host_observation.rs` own prefix verdicts and exact point completion respectively. Raw words and pages retain observations only under the original writer, pool, generation and release identity.
- Authority mutation revokes overlapping releases before a new writer is admitted. `coherency/publication` commits ready raw pages without holding the SDK owner and retains work across a blocked commit.

## Conservative boundaries

A native reader that returns at the end of a full fault window can request a larger transfer from its current producer. Only a contiguous mapped raw range best read by DMA qualifies. Keep the same guard generation, accepted writer, complete pages and queued-neighbour boundary. Actual faults trigger the transfer; mapped invalidation alone does not. Record bytes separately from queue trips when checking a sequential consumer.

Scene bodies, opaque imported storage, initialization/seed companions and diagnostic capture retain the original full-tail path when their complete effects cannot be represented. Unmapped and converted bytes retain canonical acquisition/readback. A source-relative nomination grants no byte authority and never certifies completion. Publication still rechecks the original mapping, writer, guard generation and exact covering release under its normal owners.

An early observation does not free or recycle programme, query, image, buffer or generated-command storage. The final physical receipt continues to own all of it. A later suffix fault cannot replace the earlier prefix verdict, and failed queue acceptance publishes no successful point.
