# Native image owner failure after reclamation

Normal run 20261116T220604.512702Z-performance reached texture reclamation during the confirmed save-load attempt. Its LRU records advance through at least 16 evictions. The last record reports 15,583,505,664 logical native bytes, 15,600,020,736 physical bytes and 4,162,003,456 canonical bytes.

The terminal error is NVN Object(4306) while preparing a sampled fragment image for DRAW_MESH, submission 86630, cursor 697. The attached texture is serial 37190, so the missing identity is an intermediate owner. This is neither a Vulkan Renderer error nor an executed shader guard verdict. The process exits with its original abort (-6).

## Ownership repair

Consumers.owners retains pending image-consumer identities and semantic leases. A physically published readback can remain there until the renderer validates its exact image and canonical generations. Alias, bridge and overwrite paths already consult that ownership. The native LRU previously consulted only its inactivity index and publication flags; these can admit a published image whose consumer receipt still owns it.

Commit f15bbfe8c1a8e6b513d7266e1d3ae7d472146199 makes LRU selection consult the existing Consumers.pinned proof. This preserves the owner until ordinary renderer retirement, without adding permanent residency, weakening allocation budgets or treating publication as consumer retirement. Error-only context distinguishes a missing renderer image from a missing logical alias definition.

## Limits

The precise registration and eviction of object 4306 were not logged. The source establishes an ownership hole consistent with the observed failure; this receipt does not identify the exact failed lookup. The next ordinary run must validate the change. The logs also do not establish forest rendering or execution of the previously faulting compute shader.

The adjacent JSON retains selected original messages, their line numbers, full log identity and exact candidate metadata. No build, rerun, forced crash or guest memory read was performed to create it.
