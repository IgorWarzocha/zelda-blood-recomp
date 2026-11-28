# Exact guarded-page queries

## Borrowed guard intervals

`GuardedPages` stores disjoint half-open runs keyed by exclusive end. For a
nonempty query, find the first run whose end exceeds the query start. If that
run starts at or beyond the query end, no run overlaps. Intersections start at
the same lookup and clip each run to the query. Empty queries remain false.

The gap iterator walks the same clipped intersections and emits the same holes.
A final empty sentinel emits only the remaining tail. Arming still collects the
exact newly revoked pages before changing ownership. CPU copy preparation
collects its exact protected intervals before changing PTE state. Both consume
the iterator directly.

The synchronous partition borrows the original sorted registration intervals.
It yields each asynchronous gap and synchronous intersection in the original
order, with exact clipped endpoints. Harvest classification builds only the
owned result needed after releasing the history lock. An entirely synchronous
observation bypasses guard lookup because it must retain all synchronous dirty
history even when GPU guards revoked those PTEs.

Other read-only consumers borrow the same partition: pre-write protection,
write accounting, watch re-arming, generation release and supported-range
qualification. Native stream admission takes only the first partition.
Promotion keeps an owned partition because it
changes the registration intervals during traversal. `watch_spans` retains its
owned result because its caller uses that result after the history loan ends.

## Preserved boundaries

The original history lock protects every borrowed traversal. Exact generations,
permission checks, GPU guard removal, native fault order and queued-neighbour
limits remain at their owners. Writable-PTE state remains separate from
synchronous dirty history.

Queries retain no cache, generation shortcut or negative admission result.
