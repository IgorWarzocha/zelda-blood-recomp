# Equality wait lost progress before loading

Run 20261116T220034.193457Z-performance records three real replay observations at game.err lines 11786-11788: each queue waits for event value 1336 and reads the current value as 1335. The queues later remain at the same command cursor with dependency epoch 19849. Meanwhile, cached replay observations record actual completed event-release callbacks reaching value 2894 and a canonical completion frontier beyond the retained dependency.

The bounded qualification log also records later sealed producers, but those metadata alone are not execution or acquire authority. The adjacent JSON preserves actual wait reads, cached completed-release observations and qualification metadata separately.

## Ownership repair

Renderer admission reserves future host event/counter/present result ranges for CPU exclusion. Previously it also entered them into the semantic GPU destination index. Thus a canonical atomic event consumer could wait for a later planned host store, instead of testing the presently published word and its completed release provenance.

Commit 4b9fc2385d9a8fa5ac6a28cdd88a92184e7eeae1 keeps those reservations in a separate index. Ordinary CPU admission and exact host counter reads retain both classes. Actual GPU writes/counter producers, buffer and image aliases, retained publications, current atomic equality, completion and original event acquire remain checked. Full and partial canonical retirement preserve the same ownership cuts for both indexes.

The existing bounded canonical_byte_dependency trace now names reserved_result_epoch separately, so a future capture can distinguish that reservation from a real byte producer without rereading event bytes.

## Limits

The exact producer owning epoch 19849 was outside the bounded trace window, which starts around first-present +35 seconds; the parked wait appeared around +17 seconds. The ownership invariant is supported by source and the observed sequence, but the old capture does not prove that precise producer attribution.

A later normal run of the same binary, 20261116T220604.512702Z-performance, passed Options return and reached save loading. The prior stall is timing-sensitive; this does not dismiss the ownership hole or validate the new source fix. No equality was weakened and no historical or advanced signal value was substituted.
