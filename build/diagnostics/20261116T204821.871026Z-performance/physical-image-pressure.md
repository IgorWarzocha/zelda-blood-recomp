# Physical image admission repeated without cache reclamation

Run: `/home/igorw/Documents/zelda-worktrees/forest-integration-20261116/build/diagnostics/20261116T204821.871026Z-performance`.

The stopped capture establishes a concrete image-allocation retry loop after the last required graphics pipeline became ready. The last ready receipt is log line 64730 for pipeline 1862238. Physical image retirement yields reach **512** at line 65476; canonical shadow pressure reaches **8,388,608** at line 65379. Both counters emit only at powers of two, so these are lower bounds. There are **zero native texture LRU eviction records in the entire run**.

## Exact admission arithmetic

| Owner or requirement | Bytes |
| --- | ---: |
| Logical NVN cache | 15,718,474,752 |
| Physically allocated images | 15,734,203,392 |
| Next logical and physical allocation | 3,932,160 |
| Image allowance | 15,734,936,576 |
| Physical bytes outside logical cache | 15,728,640 |
| Logical room remaining after next allocation | 12,529,664 |
| Physical deficit after next allocation | 3,198,976 |

From yield 8 through yield 512, all five logged byte inputs are unchanged. The last resource-traffic interval completes zero reads, uploads or resident transfers. Total source uploads remain 11,362 / 7,435,290,982 bytes.

The original `trim_texture_cache_projected` enters LRU retirement only when logical residency plus the new image exceeds the allowance. These captured numbers fail that test. Its final physical admission check nevertheless rejects the new allocation, polls completion and yields the recording prefix. With no logical retirement, another replay attempt sees the same physical deficit. The 15 MiB gap may include live image owners outside NVN's logical cache or retired ownership; this receipt does not identify individual images.

## Owning change

Commit `9c7bbb1` polls completed work and trims the completed image pool before classifying pressure. Either logical or physical overshoot now enters the existing checked LRU retirement path. The fixed logical low-water stop remains: a repeated attempt cannot evict another cache slice merely because earlier retirement is still pending. The final physical completion check, canonical materialization, continuation pins and image-consumer protection remain authoritative.

For these captured values the logical low-water target is 15,198,065,664 bytes, which creates ample room for the observed physical gap if ordinary inactive owners are available. The implementation does not infer that a recorded retirement has completed and does not bypass physical admission.

## Validation limits

This receipt comes from the stopped game log, checked by its full SHA-256 in the adjacent JSON, and the exact source branch. No new build or game was launched during this investigation. Root owns the next integrated run and its scene/progress acceptance. Cursor 697 is the last **logged lookahead cursor**, not proof of the final suspended command. Pipeline readiness and resource reclamation alone do not prove that the forest loaded.
