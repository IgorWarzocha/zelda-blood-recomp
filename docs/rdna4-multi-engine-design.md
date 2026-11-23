# One dependency frontier, multiple GPU engines

Build the device execution lanes as part of [the architecture pass](zelda-performance-direction.md). Extend the original ordered issue and resource owners rather than building another frame graph beside them. The GPU need not wait for host work unrelated to its next useful operation.

| Owner | Product | Rule |
| --- | --- | --- |
| Guest recording and admission | Immutable native plan plus original occurrence, current operands, ordering and fault position | Retain the original mapping, alias and authority proofs. Unresolved cases stay on the authoritative ordered path. |
| Ordered dependency frontier | Exact physical ranges and image subresources, access scopes, latest conflicting writers and outstanding readers, transitions, real events and observations | Update only when an operation adds an effect. Independent work may prepare ahead. Execute ahead of a blocked guest operation only when the proof excludes observable effects, overtaking faults or changed inputs. |
| Queue lane | Ready prefix plus accepted physical receipt keyed by queue and timeline value | Batch already-ready work without a fill threshold. Each queue has its own signal ordering. Name the exact producer and earliest consuming stage. |
| Last-use owner | Set of queue receipts for resource versions, descriptors, queries, scratch and command storage | Different queue values are not comparable. Logical eviction does not release storage. CPU-visible completion also needs the original fault verdict and canonical publication. |

## Exercise the whole route

Use a private compute lane for the proven independent full-detile class. Publish the input proof at admission, give each independently live conversion its own final image or scratch lease, run it as soon as its producers permit, and order the first graphics consumer against that result. Drive the same operation through a graphics-lane backend where a device or format declines compute. Compare first-consumer start, active overlap and the critical graphics tail. If compute competes for the same bandwidth and pushes out the draw, change the placement or launch policy, not the proof model.

For exclusive resources crossing families, emit the required matching release and acquire barriers at exact ranges or subresources and order them with the producer semaphore. Qualify any narrower ownership rule against the enabled features and actual resource creation. Concurrent sharing does not remove memory dependencies. Neither does same-queue submission order alone. Do not independently signal one unordered timeline from several queues.

Each pending node names its real releasing producer and wake route. Admit under jointly sized queue, scratch and retained input limits. Wake the original operation, requalify only mutable facts, and keep guest publication ordered even when private GPU work completes in a different order. Retain real guest event values and wraparound comparisons. A device timeline certifies a physical point, not an arbitrary guest event or a successful shader result.

Use SDMA for a substantial existing representation-preserving copy class in the same scheduler. Keep transfer-only family exposure an explicit capability. The query-only opt-in on this desktop did not execute copies. Verify the actual RADV path, including compute fallback and temporary storage for image copies. See [residency and engines](rdna4-residency-and-engines.md) and [command supply](rdna4-command-supply.md).

## What to reject

Join occurrence, proof, ready time, queue acceptance, actual execution, first consumption, retirement and guest publication. Reject changed results, first faults, guest ordering, visibility or invalid lifetime. Reject a placement that merely moves a wait to the first consumer or adds equivalent representation work. Keep independently verified work removal through an inconclusive FPS comparison. Measure overlap, transfer and memory exposure, frame tails and genuine completions separately.

Primary contracts: [Vulkan synchronization](https://docs.vulkan.org/spec/latest/chapters/synchronization.html), [synchronization examples](https://docs.vulkan.org/guide/latest/synchronization_examples.html), [RADV engine and command stream documentation](https://docs.mesa3d.org/drivers/radv.html), [Mesa 26.2.5 source](https://archive.mesa3d.org/mesa-26.2.5.tar.xz).
