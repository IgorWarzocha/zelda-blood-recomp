---
name: retain-runtime-proofs
description: "Use when hot paths repeat validation, scan unchanged metadata, copy immutable data or move unexpectedly large values."
---

Trust inputs their owner guarantees are immutable, including dumped game files.
Do not hash or validate them to detect changes that cannot happen. For replaceable
inputs, validate actual changes once and carry the result with its owner identity.
Downstream consumers reuse it without rehashing bytes, rebuilding dependency
graphs or rescanning metadata. A check needs a real invalidator or a distinct
observable obligation, not just a precedent in existing code.

Apply this to the complete chain of compatible consumers once a repeated-work
class is established. Retain the source product, its derived metadata and its
physical-use recipe together where their lifetimes match; remove superseded
rebuilds throughout that chain in one coherent batch. A profile need not sample
every equivalent call site before the ownership proof can be applied.

Use the existing ownership contract. Identify a new fact's exact object
incarnation, range and invalidating transitions only when adding a new validity
domain. Keep immutable identity, mutation history, current permission, CPU
authority, GPU lineage and physical completion distinct. A new mutable admission
should reuse immutable validation and check only the current authority it needs.

Put invalidation at the authoritative mutation site. Invalidate before mutation when readers or partial failures could otherwise expose stale evidence. Include remapping, destruction and new members in cached-absence checks. Read-only release must not impersonate a store. Acquiring a read replica preserves the existing byte authority and records readiness on the original replica owner. Publish a new writer only for the actual written footprint. A representation copy does not by itself invalidate an unchanged CPU observation or justify rebuilding its authority intervals.

Same-value and ABA writes can invalidate ownership without changing bytes. A content hash cannot prove no write occurred. Validate clipped reuse against the clipped ORIGINAL witness, not a freshly minted stamp. A matching coarse generation may avoid traversal. A changed summary calls for exact range evidence where available.

Make readers pay for changes:

- Maintain live membership and interval indexes at transitions instead of repeatedly scanning the population. Keep live decision inputs out of structural caches.
- Attach reusable receipts to the source owner. Registering one proof per consumer can move repeated validation into pruning and sorting the same subscriber list.
- Retain immutable roots and payloads through their real consumers. Preserve allocation identity and source offsets across slices, splits and copies. Carry complete owner identities instead of repeatedly hashing their contents to rebuild a cache key.
- Query uncovered gaps first. Coalesce compatible regions before expensive admission, preserving holes, permissions, generations, physical identity and offset interpretation.
- Consume an immediately adjacent admission only when no relevant execution or mutation intervenes.

Keep a plan with the logical operation that owns it. If replay pauses, index the
plan by command cursor and lend the remaining slice on resume. Include the
suspended command until it retires. Copying the suffix on each hit still makes
every resume pay for all remaining work. Rebuild when a dependency changes.
Keep the original fault order and run live writer-conflict checks on every loan.

When two planning passes straddle a capture, ask which part the capture can
change. The second pass may reuse mapping geometry for the same owner and exact
range if its mapping generation still matches. Recompute source coverage and
authority even on a match. Count actual second-pass uses separately from
eligible pairs. For resumed plans, distinguish nonempty reuse from empty hits.

When a hot path stops reusing a result, classify misses at existing lookup decisions: absent or evicted key, exact input mismatch, witness revocation or oversized refusal. Trace the rejected request through its fallback and the cache that owns the reusable product. Count repeated loads of the same key separately from recompilation and new specializations. A stable disk artifact can still churn through a too-small in-memory owner. A small child cache can lose its products when its parent evicts, so its own retained bytes do not rule out capacity churn. Charge shared payloads once and distinguish current residency from cumulative admissions and outstanding consumers. Use the observed working set, reuse distance and real memory budget to choose capacity, replacement policy or proof lifetime. Eviction is not physical retirement, and churn alone does not establish a frame-time bottleneck. Keep hard API limits and real invalidations intact.

An execution slot is not necessarily the owner of its immutable structure.
Interleaved valid combinations can replace that slot while their original
components remain unchanged. Let the exact ordered tuple of component owners
nominate a bounded aggregate product and its device-qualified schema. Borrow
that stable identity downstream instead of recreating wrappers, copying layouts
or comparing full artifacts at each visit. Keep invocation operands and selectors
fresh, and retain only the scalar owners the aggregate needs. A larger downstream
proof cache cannot repair unstable upstream identity.

Separate reusable immutable layout or source selection from live authority.
Keep changing physical operands and their exact effects with the invocation that
owns them. A static plan should not accumulate histories of those snapshots when
low reuse makes admission, ownership registration and destruction dominate the
work saved. Retain a current canonical effect product once through its actual
consumers instead. Reserve bounded cache ownership before constructing resource
registrations, and register each distinct original resource owner only once per
retained product.
For a mixed CPU/GPU input, retain only the proven copied intervals and their
original invalidation witness; re-establish current coverage of the GPU-owned
complement. A match must not renew its own proof or bypass fresh dependencies.
Instrument reuse and rejection before keeping an added cache. A zero count in
one scene proves only that scene did not exercise the path, not that it has no
value elsewhere. Today's bottleneck can hide work that matters after throughput
improves or in another area. Don't require a current FPS gain to retain a
source-proved reduction. Weigh its invariant and maintenance cost across the
supported scope; use a reversible pilot when that judgment is uncertain.
Remove a path when representative evidence shows it adds only checks and owner
churn. Source-level eligibility alone is not evidence of reuse.

Retaining an immutable owner permits work outside a broad lock. Distinguish eligibility for new work from the exact version already admitted to a consumer. Replacement revokes future reuse, while derived immutable products may remain reusable within that consumer scope. Keep current-generation eligibility separate from scope-local reuse; closing the scope releases its products. Never refresh the revoked generation or publish the old product into its replacement. Recheck mutable memory authority and publication facts separately. Version checks cannot repair an unsafe read or a lost snapshot. A pointer or weak upgrade supplies allocation identity, not current authority.

When copies dominate, trace the exact caller and built type layout, including wrappers. Box a repeatedly moved unique owner once. Box a rare large enum variant rather than allocating on the ordinary path. Share immutable payloads instead of deep cloning them. Repaint only exclusively owned buffers.

Account for what remains physically retained. Cache eviction does not retire outstanding consumers, and reduced capacity accounting is not measured RSS recovery. Avoid pinning a whole historical image for a tiny reusable fragment.

