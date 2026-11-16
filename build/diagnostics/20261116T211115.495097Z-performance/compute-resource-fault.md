# Compute pointer destination missing from admitted resources

The stopped normal-renderer run `20261116T211115.495097Z-performance`, revision `4b3e36e6718347621f19ac8bb72f403891290665`, reports a real compute access fault at game.err line 42865. The adjacent JSON preserves the log hash, exact recorded bindings, every admitted span, selected C4 provenance and source-analysis identity.

The shader is `2be2c87542c348c06d252d2f3de3456309ba9dd67d673d80c88067432aabb79d`. Its first failed access is a four-byte store at native instruction `+0x6900`, guest address `0x29bc39040`; the ticket reports 157 misses. The immutable launch identifies program `0x60be`, queue `0x13d5eb020`, submission `0xd794`, command cursor `0x10`, dispatch groups `[0xa9,1,1]`. This identity belongs to the compute verdict even though a later draw discovers the failed prefix.

The first failed address lies outside all eight declared bindings and all sixteen admitted spans. There are no omitted spans. C4 is UBO1 at `0x29bb05c00+0x180`; all 384 bytes have valid queued capture, with no recorded invalidations or writers. The actual shader analysis preserves a WRITE indexed root for this store: bank4, congruent byte0, stride16, pointer-path depth0, unknown displacement, four-byte width. Reflection therefore did not lose the store's access class.

## Replay-discovery gap

The queue preparation owner previously attached deferred discovery only to roots with additional pointer-table hops. A pointer selected directly from a guest constant bank therefore lost its discovery recipe at depth0 when queue capture could not admit the selected target. A captured pointer that later differs at replay also had no discovery route at this depth.

Commit `b849359` retains deferred recipes for guest constant-bank leaves, including unresolved alternatives, while keeping the ordinary queued generation, mapping and complete-source gates. It neither treats a pointer as target authority nor weakens the GPU fault verdict. Driver-owned and immutable local banks retain their existing route.

This source repair addresses the faulting root's missing route. The stopped run did not enable per-root receipts, so it does not establish which exact queue-candidate rejection occurred. The next selected-source capture must establish runtime acceptance; this document does not claim the fault or forest load is fixed.

## Independent pending-pipeline acceptance

Startup processed 735 retained graphics recipes, installed 578 distinct graphics pipelines, and reported zero unavailable products. All 1,856 graphics artifacts were warm. The snapshot contains exactly 735 records older than the run manifest, including both validated `NVNGPS02` pending-interface records:

- `28fa5100c53079be89f6460263f2ebd02553ea98a41fe7b0217829118f69638a.pipeline`
- `4707c8739e138018b3e500d8b0c47d532f99192db82d458f0b4d3c8165603f04.pipeline`

The preparation loop validates and rebuilds each record before pipeline-key deduplication. Zero unavailable products and successful completion establish that both pending records reconstructed from current artifacts. The log does not map their individual records to installed driver IDs; the 578 total is a cohort receipt, not a per-record attribution.

The run faults before reaching the earlier physical-image-pressure boundary. It cannot validate that independent LRU fix. The later process kill and cgroup memory exhaustion are separately owned evidence and do not replace this earlier correctness failure.
