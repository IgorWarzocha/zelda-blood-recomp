# Retained material accounting

- Charge each original shared metadata owner and backing allocation once across its current cache borrowers. Refresh lazy material metadata only after its publication generation changes. Payload bytes, container charge, native allocation storage and logical row loans describe different costs.
- `material_cache_storage_bytes` is the current unique backing-allocation charge held by retained cache borrowers. It excludes allocations held only by other owners and is not total process or device residency.
- `material_evicted_storage_live_bytes` is cumulative: it adds an allocation's bytes when its last cache charge is released while the original witness still has an owner. Later reuse and release may count that allocation again. Compare matched-window deltas as eviction churn; never report it as current live VRAM or add it to the cache-storage gauge.
- Capture-only footprint walks borrow existing owners at their bounded diagnostic cadence. Their time measures instrumentation cost and cannot be attributed to ordinary execution when capture is disabled. A repeated shared parent needs no repeated descendant traversal.
