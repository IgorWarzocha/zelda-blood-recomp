# Exact guarded-page queries

## Borrowed guard intervals

`GuardedPages` stores disjoint half-open runs. For a nonempty query, the last
run whose start is below the query end either overlaps, or its end is at or
before the query start. Every earlier run then ends no later, so one predecessor
lookup answers the original boolean question exactly. Empty queries remain false.
Generation assignment and removal still maintain the original runs.

The gap iterator walks the same clipped intersections and emits the same holes.
A final empty sentinel emits only the remaining tail. Arming still collects the
exact newly revoked pages before changing ownership. CPU copy preparation still
collects its exact protected intervals before changing PTE state. Their
intermediate gap vectors are removed.

The synchronous partition borrows the original sorted registration intervals.
It yields each asynchronous gap and synchronous intersection in the original
order, with exact clipped endpoints. Harvest classification builds only the
owned result needed after releasing the history lock. An entirely synchronous
observation bypasses guard lookup because it must retain all synchronous dirty
history even when GPU guards revoked those PTEs.

Other read-only consumers borrow the same partition: pre-write protection,
write accounting, watch re-arming, generation release and supported-range
qualification. Native stream admission asks only for the first partition and no
longer builds the remainder. Promotion keeps an owned partition because it
changes the registration intervals during traversal. `watch_spans` retains its
owned result because its caller uses that result after the history loan ends.

## Preserved boundaries

The original history lock protects every borrowed traversal. Exact generations,
permission checks, GPU guard removal, native fault order and queued-neighbour
limits remain at their existing owners. Synchronous dirty epochs are harvested
as before. Writable-PTE state remains separate from dirty history. Kernel scans,
write protection, revocation and resume operations are unchanged, including
partial-failure handling.

Queries retain no cache, generation shortcut or negative admission result.
