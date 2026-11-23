# Retained CPU write and source proofs

Use the original capture stamp and exact selected range as the reusable result.
Keep mapping ownership, observed harvest coverage and mutable write epochs
separate so repeated readers share completed observation work without claiming
that bytes are immutable.

- Qualify reuse with the original mapping identity, current readability, topology,
  sticky failure and relevant native writes. Observation coverage skips only
  already-completed harvest work in the same ownership period/topology; stamp
  comparisons still inspect current epochs. Same-value stores advance epochs.
- For clipped GPU sources, use `cpu_source_status_observed` on the original stamp
  and exact selected range. Native page epochs, canonical interval watermarks and
  GPU lineage prove different facts. An unchanged owner watermark can lend its
  result directly; a changed watermark needs only the affected range query.
  A newer enclosing block rejects reuse only when the query covers that block;
  otherwise inspect the selected pages.
- Preserve original pages before any mutation. COW page rounding does not enlarge
  exact capture coverage. Publish saved bytes and remove pending pages together
  after the full read batch; a later current-RAM read cannot repair a partial
  historical capture.
- Track synchronous dirtiness and writable PTEs separately, recording both before
  releasing WP. Clear dirtiness only over successfully reprotected harvest
  intersections. PTE eviction does not complete a harvest.
- Re-arm intersecting writable pages for each new capture under the history lock.
  A partial ioctl failure retains the original history and conservative ledger
  state, including the failure that subsequent reuse must observe.
- Native harvesting omits only asynchronous pages observed PTE-revoked under
  the original GPU guard's history lock. Arming holds history through revocation;
  publication, rollback and broker finish_event hold it through PTE resume and
  removal. AddressSpace commits post-revocation async source epochs before a
  later observation. A broker resume/store after the guarded observation is a
  post-observation write, as after a page-table scan; it does not justify longer
  freshness. Preserve synchronous dirty history even on revoked pages, and keep
  canonical epochs and ordinary fresh-observation boundaries independent.
