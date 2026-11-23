# Architecture priorities

- Capture the immutable SDK buffer directory at queue admission, before guest return. Preparation consumes that original directory while later buffer wrapper initialization/finalization proceeds under its own directory transaction owner, without GuestDevice. Keep the ABI object write and directory mutation together. GPU address ownership belongs to the original pool; wrapper metadata is not a submission-wide lease on all preparation.
- Pools.entries is the sole live SDK pool-object registry. Share that original map, not a copied catalogue or an admitted address Index. Clone the current Pool under a brief entries lock and release it before directory edits or native work. Directory-to-entries lookup matches existing getters; never hold entries while acquiring the directory owner.
- Detached buffer wrapper admission holds a short metadata read lease through lookup and publication. Pool finalization/remapping retain their original write lease, current incarnation transition, mapping revocation and physical retirement. Holding an allocation Arc alone never grants new wrapper eligibility.
- Share bounded ordered metadata pages, including equal-base object sets. An edit copies its changed pages and compact index while admitted snapshots keep the original allocation Arcs and incarnations. Split/coalesce metadata independently of physical storage lifetime; never clone the complete wrapper tree for one edit.
- Invalidate pointer reuse at the exact queried selection point. Track positive and negative choices and overlapping-buffer precedence. Directory generations order snapshots; they do not revoke unrelated selections.

# Selection and retirement contracts

- Mapped invalidation requests CPU cache visibility, not a GPU fence or a CPU byte copy. With the native page broker active, retain the original GPU authority and guards until a real CPU reader/store admits its exact operand. SDK/HLE nonfaulting accesses must admit before acquiring their owner locks; only an unavailable guard mechanism uses eager mapped invalidation. Flush still captures only CPU-owned holes, and pool retirement keeps its original observation/cut.

- Preserve selection order: descending base, then ascending size and object order. A removal or replacement changes only the live directory and cannot mutate an admitted page.
- Pointer history must prove incarnation membership in the current admission snapshot. An old snapshot keeping a Weak incarnation alive does not prove that the incarnation exists in a later snapshot.
- Compare a historical selection with the current directory before subscribing its reuse watch. Reuse against a snapshot older than watch registration must compare that snapshot's captured choices. Watch registration and live mutation share one narrow lock, so no change can fall between comparison and subscription. Bound/prune dead weak watchers without keeping retired resources alive.
- Publish physical guest membership through the original native allocation registration at the same successful SDK pool-book insertion. Retire that registration at the original physical-range removal after unmapping; admitted snapshots cannot postpone its revocation. A reserved registration remains unpublished during initialization and revokes on abandonment. Native footprints keep a read receipt, never the publishing owner.
- Preserve original immutable pool geometry and mapping row owners, including vacancies. Pool remap and retirement retain their metadata protection even though buffer wrapper edits no longer block preparation.
- Retire native plan links before removing the pool's mappings/storage, while the admitted original backing is still identifiable. Cached ownership is revocable; independently admitted physical leases survive until actual completion.

# Avoid

- Do not use the pool-wide buffer version as a substitute for the exact selected wrapper or absence proof.
- Do not infer overlap precedence or membership from an object address, an alive allocation or a latest-directory lookup performed after admission.
- Do not recycle backing by cache eviction or metadata-page lifetime alone, and do not restore a global wrapper barrier to conceal missing snapshot ownership.
