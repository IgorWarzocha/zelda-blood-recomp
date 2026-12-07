//! Optional byte values at the native queue cut, not CPU memory authority.
//! Unknown writes shadow the accepted plane until their submission commits.
use super::residency::Intervals;
use crate::map::SharedSpace;
use memory::{CpuSourceStamp, CpuSourceStatus, GuestAddr};
use nvn::{RawProducer, UploadMiss, UploadWitness};
use std::{
    cell::RefCell,
    fmt,
    ops::Range,
    sync::{Arc, Mutex, Weak},
};

mod direct_coherent {
    //! Lock-free-fast-path canonical word reads for direct-coherent pools.
    //!
    //! For host-imported pools backed by `shared.canonical`, CPU writes are
    //! already visible in `shared.canonical` without `SmallSeeds` or `CpuSeed`
    //! double-harvests, and completed GPU raw writes are host-visible after
    //! the trailing `HOST_READ` barrier. In-flight GPU writes and live VRAM
    //! `VkImage` writes shadow their physical BDA range until completed/cleared.
    use super::Intervals;
    use std::{
        collections::BTreeMap,
        ops::Range,
        sync::{
            OnceLock, RwLock,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[derive(Clone)]
    struct DirectPool {
        phys_end: u64,
        guest_start: u64,
        view: memory::CanonicalView,
    }

    struct InFlightShadow {
        receipt: nvn::Submission,
        min_start: u64,
        max_end: u64,
        buckets: [u64; 4],
        ranges: Vec<Range<u64>>,
    }

    #[derive(Default)]
    struct Registry {
        /// Sorted by `phys_start` for cache-friendly lookup without `BTreeMap` pointer chasing.
        pools: Vec<(u64, DirectPool)>,
        /// CPU guest_start -> (guest_end, phys_start) for O(log P) CPU-address queries.
        cpu_pools: BTreeMap<u64, (u64, u64)>,
        image_shadows: Intervals<()>,
        image_shadow_buckets: [u64; 4],
        in_flight: Vec<InFlightShadow>,
        in_flight_min: u64,
        in_flight_max: u64,
        in_flight_buckets: [u64; 4],
    }

    #[inline]
    fn range_buckets(start: u64, end: u64) -> [u64; 4] {
        if start >= end {
            return [0; 4];
        }
        const SHIFT: u32 = 24;
        let first = start >> SHIFT;
        let last = (end - 1) >> SHIFT;
        if first == last {
            let idx = (first & 255) as usize;
            let mut mask = [0u64; 4];
            mask[idx >> 6] = 1u64 << (idx & 63);
            return mask;
        }
        if last - first >= 255 {
            return [u64::MAX; 4];
        }
        let mut mask = [0u64; 4];
        for b in first..=last {
            let idx = (b & 255) as usize;
            mask[idx >> 6] |= 1u64 << (idx & 63);
        }
        mask
    }

    #[inline]
    fn buckets_or(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
        [a[0] | b[0], a[1] | b[1], a[2] | b[2], a[3] | b[3]]
    }

    #[inline]
    fn buckets_intersect(a: [u64; 4], b: [u64; 4]) -> bool {
        ((a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3])) != 0
    }

    static POOL_COUNT: AtomicUsize = AtomicUsize::new(0);
    static SHADOW_COUNT: AtomicUsize = AtomicUsize::new(0);
    static IN_FLIGHT_COUNT: AtomicUsize = AtomicUsize::new(0);
    static REGISTRY: OnceLock<RwLock<Registry>> = OnceLock::new();

    fn registry() -> &'static RwLock<Registry> {
        REGISTRY.get_or_init(|| RwLock::new(Registry::default()))
    }

    #[inline]
    fn overlaps_sorted(ranges: &[Range<u64>], query: &Range<u64>) -> bool {
        let idx = ranges.partition_point(|r| r.end <= query.start);
        idx < ranges.len() && ranges[idx].start < query.end
    }

    fn subtract_range(ranges: &mut Vec<Range<u64>>, cut: &Range<u64>) {
        if cut.is_empty() || ranges.is_empty() {
            return;
        }
        let first = ranges.partition_point(|r| r.end <= cut.start);
        if first == ranges.len() || ranges[first].start >= cut.end {
            return;
        }
        let mut out = Vec::with_capacity(ranges.len() + 1);
        out.extend_from_slice(&ranges[..first]);
        let mut i = first;
        while i < ranges.len() && ranges[i].start < cut.end {
            let r = &ranges[i];
            if r.start < cut.start {
                out.push(r.start..cut.start);
            }
            if r.end > cut.end {
                out.push(cut.end..r.end);
            }
            i += 1;
        }
        out.extend_from_slice(&ranges[i..]);
        *ranges = out;
    }

    impl Registry {
        #[inline]
        fn find_pool(&self, bda: u64) -> Option<(u64, &DirectPool)> {
            let slice = self.pools.as_slice();
            if slice.is_empty() {
                return None;
            }
            let pos = if slice.len() <= 8 {
                let mut idx = 0;
                while idx < slice.len() && slice[idx].0 <= bda {
                    idx += 1;
                }
                idx
            } else {
                slice.partition_point(|&(start, _)| start <= bda)
            };
            let idx = pos.checked_sub(1)?;
            let (start, ref pool) = slice[idx];
            Some((start, pool))
        }

        fn rebuild_in_flight_summary(&mut self) {
            let mut min = u64::MAX;
            let mut max = 0u64;
            let mut buckets = [0u64; 4];
            for b in &self.in_flight {
                min = min.min(b.min_start);
                max = max.max(b.max_end);
                buckets = buckets_or(buckets, b.buckets);
            }
            self.in_flight_min = min;
            self.in_flight_max = max;
            self.in_flight_buckets = buckets;
        }

        #[inline]
        fn sync_shadow_count(&mut self) {
            if !self.image_shadows.any() {
                self.image_shadow_buckets = [0; 4];
            }
            self.rebuild_in_flight_summary();
            let has_in_flight = !self.in_flight.is_empty();
            IN_FLIGHT_COUNT.store(usize::from(has_in_flight), Ordering::Release);
            SHADOW_COUNT.store(
                usize::from(self.image_shadows.any() || has_in_flight),
                Ordering::Release,
            );
        }

        fn prune_completed(&mut self) {
            let poll_gpu = self.in_flight.len() >= 8;
            let mut incomplete: Vec<nvn::Submission> = Vec::new();
            self.in_flight.retain(|b| {
                if b.receipt.is_known_complete() {
                    return false;
                }
                if !poll_gpu {
                    return true;
                }
                if incomplete.iter().any(|t| t.same_timeline(&b.receipt)) {
                    return true;
                }
                if b.receipt.completed().unwrap_or(false) {
                    false
                } else {
                    incomplete.push(b.receipt.clone());
                    true
                }
            });
            self.sync_shadow_count();
        }

        fn remove_range(&mut self, range: &Range<u64>) {
            self.image_shadows.remove(range.clone());
            self.in_flight.retain_mut(|b| {
                if b.receipt.is_known_complete() {
                    return false;
                }
                if range.end > b.min_start && range.start < b.max_end {
                    subtract_range(&mut b.ranges, range);
                    if let (Some(first), Some(last)) = (b.ranges.first(), b.ranges.last()) {
                        b.min_start = first.start;
                        b.max_end = last.end;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                }
            });
            self.sync_shadow_count();
        }
    }

    fn coalesce_ranges(ranges: &mut Vec<Range<u64>>) {
        if ranges.is_empty() {
            return;
        }
        ranges.sort_unstable_by_key(|r| r.start);
        let mut out = 0usize;
        for i in 0..ranges.len() {
            if ranges[i].is_empty() {
                continue;
            }
            if out > 0 && ranges[i].start <= ranges[out - 1].end {
                ranges[out - 1].end = ranges[out - 1].end.max(ranges[i].end);
            } else {
                ranges.swap(out, i);
                out += 1;
            }
        }
        ranges.truncate(out);
    }

    pub(in crate::graphics::guest_memory) fn register_direct_pool(
        phys_start: u64,
        guest_start: u64,
        view: memory::CanonicalView,
    ) {
        let size = view.size();
        let phys_end = phys_start.saturating_add(size);
        let guest_end = guest_start.saturating_add(size);
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        guard.remove_range(&(phys_start..phys_end));
        let pool = DirectPool {
            phys_end,
            guest_start,
            view,
        };
        match guard.pools.binary_search_by_key(&phys_start, |&(s, _)| s) {
            Ok(idx) => {
                let old = std::mem::replace(&mut guard.pools[idx].1, pool);
                guard.cpu_pools.remove(&old.guest_start);
            }
            Err(idx) => {
                guard.pools.insert(idx, (phys_start, pool));
                POOL_COUNT.fetch_add(1, Ordering::Release);
            }
        }
        guard.cpu_pools.insert(guest_start, (guest_end, phys_start));
    }

    pub(in crate::graphics::guest_memory) fn unregister_direct_pool(phys_range: Range<u64>) {
        if POOL_COUNT.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        guard.remove_range(&phys_range);
        if let Ok(idx) = guard
            .pools
            .binary_search_by_key(&phys_range.start, |&(s, _)| s)
        {
            let (_, old) = guard.pools.remove(idx);
            guard.cpu_pools.remove(&old.guest_start);
            POOL_COUNT.fetch_sub(1, Ordering::Release);
        }
    }

    pub(in crate::graphics::guest_memory) fn record_direct_raw_writes_batch(
        ranges: &mut Vec<Range<u64>>,
        receipt: nvn::Submission,
    ) {
        if POOL_COUNT.load(Ordering::Acquire) == 0 || ranges.is_empty() {
            return;
        }
        coalesce_ranges(ranges);
        if ranges.is_empty() {
            return;
        }
        let min_start = ranges.first().unwrap().start;
        let max_end = ranges.last().unwrap().end;
        let mut buckets = [0u64; 4];
        for r in ranges.iter() {
            buckets = buckets_or(buckets, range_buckets(r.start, r.end));
        }
        let batch = InFlightShadow {
            receipt,
            min_start,
            max_end,
            buckets,
            ranges: std::mem::take(ranges),
        };
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        guard.prune_completed();
        guard.in_flight.push(batch);
        guard.sync_shadow_count();
    }

    pub(in crate::graphics::guest_memory) fn record_direct_image_writes_batch(
        ranges: &mut Vec<Range<u64>>,
    ) {
        if POOL_COUNT.load(Ordering::Acquire) == 0 || ranges.is_empty() {
            return;
        }
        coalesce_ranges(ranges);
        if ranges.is_empty() {
            return;
        }
        let mut buckets = [0u64; 4];
        for r in ranges.iter() {
            buckets = buckets_or(buckets, range_buckets(r.start, r.end));
        }
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        guard.image_shadows.set_disjoint(ranges, ());
        guard.image_shadow_buckets = buckets_or(guard.image_shadow_buckets, buckets);
        guard.sync_shadow_count();
    }

    pub(in crate::graphics::guest_memory) fn clear_direct_shadows(phys_range: &Range<u64>) {
        if POOL_COUNT.load(Ordering::Acquire) == 0
            || SHADOW_COUNT.load(Ordering::Acquire) == 0
            || phys_range.is_empty()
        {
            return;
        }
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        guard.remove_range(phys_range);
    }

    pub(in crate::graphics::guest_memory) fn clear_direct_image_shadows(phys_range: &Range<u64>) {
        if SHADOW_COUNT.load(Ordering::Acquire) == 0 || phys_range.is_empty() {
            return;
        }
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        guard.image_shadows.remove(phys_range.clone());
        guard.sync_shadow_count();
    }

    pub(in crate::graphics::guest_memory) fn clear_direct_shadows_by_cpu(cpu_range: &Range<u64>) {
        if POOL_COUNT.load(Ordering::Acquire) == 0
            || SHADOW_COUNT.load(Ordering::Acquire) == 0
            || cpu_range.is_empty()
        {
            return;
        }
        let mut guard = registry().write().unwrap_or_else(|e| e.into_inner());
        let mut to_clear = Vec::new();
        // Check at most one entry starting before `cpu_range.start` plus entries starting inside.
        let mut check = |guest_start: u64, guest_end: u64, phys_start: u64| {
            let lo = cpu_range.start.max(guest_start);
            let hi = cpu_range.end.min(guest_end);
            if lo < hi {
                to_clear.push((phys_start + (lo - guest_start))..(phys_start + (hi - guest_start)));
            }
        };
        if let Some((&gs, &(ge, ps))) = guard.cpu_pools.range(..cpu_range.start).next_back() {
            check(gs, ge, ps);
        }
        for (&gs, &(ge, ps)) in guard.cpu_pools.range(cpu_range.start..cpu_range.end) {
            check(gs, ge, ps);
        }
        for range in &to_clear {
            guard.remove_range(range);
        }
    }

    pub(in crate::graphics::guest_memory) fn is_direct_coherent_bda(bda: u64, size: u64) -> bool {
        if POOL_COUNT.load(Ordering::Acquire) == 0 || size == 0 {
            return false;
        }
        let Some(end) = bda.checked_add(size) else {
            return false;
        };
        let guard = registry().read().unwrap_or_else(|e| e.into_inner());
        guard
            .find_pool(bda)
            .is_some_and(|(_, pool)| end <= pool.phys_end)
    }

    pub(in crate::graphics) fn has_in_flight_direct_cpu_write(address: u64, size: u64) -> bool {
        if POOL_COUNT.load(Ordering::Acquire) == 0
            || IN_FLIGHT_COUNT.load(Ordering::Acquire) == 0
            || size == 0
        {
            return false;
        }
        let Some(end) = address.checked_add(size) else {
            return false;
        };
        let mut saw_completed = false;
        let in_flight = {
            let guard = registry().read().unwrap_or_else(|e| e.into_inner());
            let mut found = false;
            let mut probe = |guest_start: u64, guest_end: u64, phys_start: u64| -> bool {
                let lo = address.max(guest_start);
                let hi = end.min(guest_end);
                if lo >= hi {
                    return false;
                }
                let phys_lo = phys_start + (lo - guest_start);
                let phys_hi = phys_start + (hi - guest_start);
                let query = phys_lo..phys_hi;
                for batch in guard.in_flight.iter().rev() {
                    if batch.receipt.is_known_complete() {
                        saw_completed = true;
                        continue;
                    }
                    if query.end > batch.min_start
                        && query.start < batch.max_end
                        && overlaps_sorted(&batch.ranges, &query)
                    {
                        if batch.receipt.completed().unwrap_or(false) {
                            saw_completed = true;
                        } else {
                            return true;
                        }
                    }
                }
                false
            };
            if let Some((&gs, &(ge, ps))) = guard.cpu_pools.range(..address).next_back()
                && probe(gs, ge, ps)
            {
                found = true;
            }
            if !found {
                for (&gs, &(ge, ps)) in guard.cpu_pools.range(address..end) {
                    if probe(gs, ge, ps) {
                        found = true;
                        break;
                    }
                }
            }
            found
        };
        if saw_completed && let Ok(mut guard) = registry().try_write() {
            guard.prune_completed();
        }
        in_flight
    }

    #[inline]
    fn shadowed(guard: &Registry, range: Range<u64>) -> (bool, bool) {
        let q_buckets = range_buckets(range.start, range.end);
        if buckets_intersect(guard.image_shadow_buckets, q_buckets)
            && guard.image_shadows.any_overlap(range.clone())
        {
            return (true, false);
        }
        if guard.in_flight.is_empty()
            || range.end <= guard.in_flight_min
            || range.start >= guard.in_flight_max
            || !buckets_intersect(guard.in_flight_buckets, q_buckets)
        {
            return (false, false);
        }
        let mut saw_completed = false;
        for batch in guard.in_flight.iter().rev() {
            if batch.receipt.is_known_complete() {
                saw_completed = true;
                continue;
            }
            if range.end > batch.min_start
                && range.start < batch.max_end
                && buckets_intersect(batch.buckets, q_buckets)
                && overlaps_sorted(&batch.ranges, &range)
            {
                if batch.receipt.completed().unwrap_or(false) {
                    saw_completed = true;
                } else {
                    return (true, saw_completed);
                }
            }
        }
        (false, saw_completed)
    }

    pub(super) fn read_direct_u32(bda: u64) -> Option<u32> {
        if POOL_COUNT.load(Ordering::Acquire) == 0 {
            return None;
        }
        let end = bda.checked_add(4)?;
        let mut saw_completed = false;
        let word = {
            let guard = registry().read().unwrap_or_else(|e| e.into_inner());
            let (start, pool) = guard.find_pool(bda)?;
            if end > pool.phys_end {
                return None;
            }
            if SHADOW_COUNT.load(Ordering::Acquire) != 0 {
                let (is_shadowed, completed) = shadowed(&guard, bda..end);
                saw_completed = completed;
                if is_shadowed {
                    return None;
                }
            }
            pool.view.read_u32(bda - start)
        };
        if saw_completed && let Ok(mut guard) = registry().try_write() {
            guard.prune_completed();
        }
        word
    }

    pub(super) fn read_direct_bytes(bda: u64, out: &mut [u8]) -> bool {
        if POOL_COUNT.load(Ordering::Acquire) == 0 || out.is_empty() {
            return false;
        }
        let Some(end) = bda.checked_add(out.len() as u64) else {
            return false;
        };
        let mut saw_completed = false;
        let ok = {
            let guard = registry().read().unwrap_or_else(|e| e.into_inner());
            let Some((start, pool)) = guard.find_pool(bda) else {
                return false;
            };
            if end > pool.phys_end {
                return false;
            }
            if SHADOW_COUNT.load(Ordering::Acquire) != 0 {
                let (is_shadowed, completed) = shadowed(&guard, bda..end);
                saw_completed = completed;
                if is_shadowed {
                    return false;
                }
            }
            pool.view.read_bytes(bda - start, out)
        };
        if saw_completed && let Ok(mut guard) = registry().try_write() {
            guard.prune_completed();
        }
        ok
    }

    /// Batch-verify strided direct-coherent spans and expected `(bda, word)` pairs
    /// under a single `registry().read()` lock acquisition. Returns:
    /// - `Some(true)` if all checked entries matched directly
    /// - `Some(false)` if any strided span failed or any direct-read word mismatched
    /// - `None` if any word was shadowed or outside direct pools (caller falls back to `read_checked`).
    pub(super) fn verify_direct_batch(
        pending_words: &Intervals<Option<super::View>>,
        strided: &[(u64, u32, u64)],
        words: &[(u64, u32)],
    ) -> Option<bool> {
        if POOL_COUNT.load(Ordering::Acquire) == 0 {
            return strided
                .is_empty()
                .then_some(words.is_empty())
                .and_then(|ok| ok.then_some(true));
        }
        let check_shadow = SHADOW_COUNT.load(Ordering::Acquire) != 0;
        let mut saw_completed = false;
        let result = {
            let guard = registry().read().unwrap_or_else(|e| e.into_inner());
            let mut last_pool: Option<(u64, &DirectPool)> = None;
            let mut lookup = |addr: u64, end: u64| -> Option<(u64, &DirectPool)> {
                if let Some((s, p)) = last_pool
                    && addr >= s
                    && end <= p.phys_end
                {
                    return Some((s, p));
                }
                let found = guard.find_pool(addr)?;
                if end > found.1.phys_end {
                    return None;
                }
                last_pool = Some(found);
                Some(found)
            };
            let mut outcome = Some(true);
            for &(physical, step, count) in strided {
                if count == 0 {
                    continue;
                }
                let Some(last_off) = (count - 1).checked_mul(u64::from(step)) else {
                    outcome = Some(false);
                    break;
                };
                let Some(end) = physical
                    .checked_add(last_off)
                    .and_then(|v| v.checked_add(4))
                else {
                    outcome = Some(false);
                    break;
                };
                if pending_words.any_overlap(physical..end) {
                    outcome = Some(false);
                    break;
                }
                let Some((start, pool)) = lookup(physical, end) else {
                    outcome = Some(false);
                    break;
                };
                let base_off = physical - start;
                if base_off
                    .checked_add(last_off)
                    .and_then(|v| v.checked_add(4))
                    .is_none_or(|v| v > pool.view.size())
                {
                    outcome = Some(false);
                    break;
                }
                if check_shadow {
                    let (is_shadowed, completed) = shadowed(&guard, physical..end);
                    saw_completed |= completed;
                    if is_shadowed {
                        outcome = Some(false);
                        break;
                    }
                }
            }
            if outcome == Some(true) {
                for &(bda, expected) in words {
                    let Some(end) = bda.checked_add(4) else {
                        outcome = Some(false);
                        break;
                    };
                    if pending_words.any_overlap(bda..end) {
                        outcome = None;
                        break;
                    }
                    let Some((start, pool)) = lookup(bda, end) else {
                        outcome = None;
                        break;
                    };
                    if check_shadow {
                        let (is_shadowed, completed) = shadowed(&guard, bda..end);
                        saw_completed |= completed;
                        if is_shadowed {
                            outcome = None;
                            break;
                        }
                    }
                    let Some(actual) = pool.view.read_u32(bda - start) else {
                        outcome = None;
                        break;
                    };
                    if actual != expected {
                        outcome = Some(false);
                        break;
                    }
                }
            }
            outcome
        };
        if saw_completed && let Ok(mut guard) = registry().try_write() {
            guard.prune_completed();
        }
        result
    }

    pub(super) fn visit_direct_strided(
        physical: u64,
        step: u32,
        count: u64,
        accept: Option<&mut dyn FnMut(u32)>,
    ) -> bool {
        if count == 0 {
            return true;
        }
        if POOL_COUNT.load(Ordering::Acquire) == 0 {
            return false;
        }
        let Some(last_off) = (count - 1).checked_mul(u64::from(step)) else {
            return false;
        };
        let Some(end) = physical
            .checked_add(last_off)
            .and_then(|v| v.checked_add(4))
        else {
            return false;
        };
        let mut saw_completed = false;
        let ok = {
            let guard = registry().read().unwrap_or_else(|e| e.into_inner());
            let Some((start, pool)) = guard.find_pool(physical) else {
                return false;
            };
            if end > pool.phys_end {
                return false;
            }
            let base_off = physical - start;
            if base_off
                .checked_add(last_off)
                .and_then(|v| v.checked_add(4))
                .is_none_or(|v| v > pool.view.size())
            {
                return false;
            }
            if SHADOW_COUNT.load(Ordering::Acquire) != 0 {
                let (is_shadowed, completed) = shadowed(&guard, physical..end);
                saw_completed = completed;
                if is_shadowed {
                    return false;
                }
            }
            if let Some(accept) = accept {
                let step_u64 = u64::from(step);
                for k in 0..count {
                    let Some(word) = pool.view.read_u32(base_off + k * step_u64) else {
                        return false;
                    };
                    accept(word);
                }
            }
            true
        };
        if saw_completed && let Ok(mut guard) = registry().try_write() {
            guard.prune_completed();
        }
        ok
    }
}
pub(in crate::graphics) use direct_coherent::has_in_flight_direct_cpu_write;
pub(in crate::graphics::guest_memory) use direct_coherent::{
    clear_direct_image_shadows, clear_direct_shadows, clear_direct_shadows_by_cpu,
    is_direct_coherent_bda, record_direct_image_writes_batch, record_direct_raw_writes_batch,
    register_direct_pool, unregister_direct_pool,
};

mod events {
    //! Optional exact values of accepted device event producers. They authorize
    //! queue ordering and completed SDK scalar reads only; guest RAM visibility
    //! still belongs to canonical publication.
    use super::*;
    use std::sync::OnceLock;

    pub(super) struct EventProof {
        address: u64,
        value: Option<u32>,
        receipt: OnceLock<nvn::Submission>,
    }
    impl EventProof {
        pub fn new(address: u64, value: Option<u32>) -> Self {
            Self {
                address,
                value,
                receipt: OnceLock::new(),
            }
        }
        pub fn accepted(&self, receipt: &nvn::Submission) {
            // A batch can contain unrelated work after the atomic. A missing
            // physical event point is not authority to lend its whole-tail value.
            if let Some(exact) = receipt.event_receipt(self.address) {
                self.receipt.get_or_init(|| exact.clone());
            }
        }
    }
    impl Words {
        pub fn changes_event(&self, address: u64) -> bool {
            self.0.any_overlap(address..address + 4)
        }

        pub fn event_result(
            &self,
            pending: &Self,
            loan: &mut WordLoan<'_>,
            producer: &RawProducer,
        ) -> Option<u32> {
            let RawProducer::Event { dst, add, value } = producer else {
                return None;
            };
            if *add {
                self.read_checked(pending, loan, dst.start)
                    .ok()
                    .map(|(prior, _)| prior.wrapping_add(*value))
            } else {
                Some(*value)
            }
        }
        fn event_at(&self, address: u64) -> Option<&EventProof> {
            let end = address.checked_add(4)?;
            let (_, view) = self.0.at_covering(&(address..end))?;
            let event = view.as_ref()?.event.as_deref()?;
            (event.address == address).then_some(event)
        }

        /// Nomination from the unsubmitted overlay only. A pending value is not
        /// a queue-wait receipt and grants neither visibility nor completion.
        pub fn pending_event_value(&self, address: u64) -> Option<u32> {
            let event = self.event_at(address)?;
            if event.receipt.get().is_none() {
                event.value
            } else {
                None
            }
        }

        pub fn event_producer(&self, address: u64) -> Option<(u32, nvn::Submission)> {
            let event = self.event_at(address)?;
            Some((event.value?, event.receipt.get()?.clone()))
        }

        pub fn event_observation(&self, address: u64) -> Option<(Option<u32>, nvn::Submission)> {
            let event = self.event_at(address)?;
            Some((event.value, event.receipt.get()?.clone()))
        }
    }
}
use events::EventProof;
mod loan;
mod memo {
    //! Immutable source fragments already observed by the ordered qualifier.
    use super::*;

    const SLOTS: usize = 8192;

    struct Entry {
        source: Weak<Source>,
        offset: u64,
        len: u8,
        bytes: [u8; 4],
    }

    #[derive(Default)]
    pub(super) struct Memo(Box<[Option<Entry>]>);

    impl Memo {
        fn slot(source: &Arc<Source>, offset: u64, len: usize) -> usize {
            let address = Arc::as_ptr(source) as usize as u64;
            let hash =
                (address.rotate_left(32) ^ offset ^ len as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            (hash >> (64 - SLOTS.trailing_zeros())) as usize
        }

        pub(super) fn read(&self, source: &Arc<Source>, offset: u64, out: &mut [u8]) -> bool {
            let Some(Some(entry)) = self.0.get(Self::slot(source, offset, out.len())) else {
                return false;
            };
            if !std::ptr::eq(entry.source.as_ptr(), Arc::as_ptr(source))
                || entry.offset != offset
                || usize::from(entry.len) != out.len()
            {
                return false;
            }
            out.copy_from_slice(&entry.bytes[..out.len()]);
            true
        }

        pub(super) fn remember(&mut self, source: &Arc<Source>, offset: u64, value: &[u8]) {
            if self.0.is_empty() {
                self.0 = std::iter::repeat_with(|| None).take(SLOTS).collect();
            }
            let mut bytes = [0; 4];
            bytes[..value.len()].copy_from_slice(value);
            self.0[Self::slot(source, offset, value.len())] = Some(Entry {
                source: Arc::downgrade(source),
                offset,
                len: value.len() as u8,
                bytes,
            });
        }
    }
}
mod producer;
mod small {
    //! Optional inline upload snapshots live only as long as exact ordered
    //! physical provenance names them, including surviving copies.
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };

    const CLASS_MAX: usize = 4 * 1024;
    const LIVE_LIMIT: usize = 32 << 20;

    #[derive(Default)]
    pub(in crate::graphics::guest_memory) struct SmallSeeds(Arc<Budget>);

    #[derive(Default)]
    struct Budget {
        live: AtomicUsize,
    }

    #[derive(Clone)]
    pub(in crate::graphics::guest_memory) enum SmallSeed {
        NotSmall,
        BudgetFull,
        Kept(Arc<Payload>),
    }

    pub(in crate::graphics::guest_memory) struct Payload {
        data: Vec<u8>,
        budget: Arc<Budget>,
    }

    impl Drop for Payload {
        fn drop(&mut self) {
            self.budget.live.fetch_sub(self.data.capacity(), Relaxed);
        }
    }

    impl SmallSeeds {
        pub fn retain(&self, data: Vec<u8>) -> SmallSeed {
            let bytes = data.capacity();
            if bytes > CLASS_MAX {
                return SmallSeed::NotSmall;
            }
            let room = self.0.live.try_update(Relaxed, Relaxed, |live| {
                (live + bytes <= LIVE_LIMIT).then_some(live + bytes)
            });
            if room.is_err() {
                return SmallSeed::BudgetFull;
            }
            SmallSeed::Kept(Arc::new(Payload {
                data,
                budget: self.0.clone(),
            }))
        }
    }

    impl SmallSeed {
        pub(super) fn read(&self, offset: u64, out: &mut [u8]) -> Option<()> {
            let Self::Kept(payload) = self else {
                return None;
            };
            let start = usize::try_from(offset).ok()?;
            let bytes = payload.data.get(start..start.checked_add(out.len())?)?;
            out.copy_from_slice(bytes);
            Some(())
        }

        pub(super) fn status(&self) -> &'static str {
            match self {
                Self::NotSmall => "outside_class",
                Self::BudgetFull => "budget_full",
                Self::Kept(_) => "outside_capture",
            }
        }

        pub(super) fn present(&self) -> bool {
            matches!(self, Self::Kept(_))
        }
    }
}
pub(in crate::graphics::guest_memory) use loan::WordLoan;
use memo::Memo;
pub(in crate::graphics::guest_memory) use small::{SmallSeed, SmallSeeds};

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Words(Intervals<Option<View>>, RefCell<Memo>);

#[derive(Clone)]
struct View {
    source: Arc<Source>,
    // Translate a physical destination back into the original producer.
    delta: u64,
    event: Option<Arc<EventProof>>,
}

impl PartialEq for View {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source)
            && self.delta == other.delta
            && match (&self.event, &other.event) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

enum Source {
    // A real event producer with no proved result; no byte prediction.
    UnknownEvent,
    Repeat([u8; 4]),
    Snapshot(Arc<[u8]>),
    Bytes {
        upload: Option<UploadWitness>,
        original: Option<CpuSeed>,
        small: SmallSeed,
    },
}

struct CpuSeed {
    space: Weak<Mutex<memory::AddressSpace>>,
    start: u64,
    stamp: Arc<CpuSourceStamp>,
}

impl CpuSeed {
    fn read(&self, loan: &mut WordLoan<'_>, offset: u64, out: &mut [u8]) -> Result<(), CpuMiss> {
        let space = loan.borrow(&self.space)?;
        let address = GuestAddr::new(self.start.checked_add(offset).ok_or(CpuMiss::Overflow)?);
        let size = out.len() as u64;
        // Guest stores bypass the AddressSpace lock. Harvest independently
        // on both sides, against the *original* captured upload's witness.
        let mut before = space.cpu_write_observation();
        let status = space
            .cpu_source_status_observed(&self.stamp, address, size, &mut before)
            .map_err(|_| CpuMiss::Watch)?;
        if status != CpuSourceStatus::Unchanged {
            return Err(CpuMiss::Before(status));
        }
        space
            .canonical_read(address, out)
            .map_err(|_| CpuMiss::Unreadable)?;
        let mut after = space.cpu_write_observation();
        let status = space
            .cpu_source_status_observed(&self.stamp, address, size, &mut after)
            .map_err(|_| CpuMiss::Watch)?;
        if status != CpuSourceStatus::Unchanged {
            return Err(CpuMiss::After(status));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum CpuMiss {
    NoLoan,
    WrongSpace,
    ProjectionBudget,
    Locked,
    Poisoned,
    Overflow,
    Watch,
    Unreadable,
    Before(CpuSourceStatus),
    After(CpuSourceStatus),
}

impl fmt::Display for CpuMiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoLoan => f.write_str("no_loan_owner"),
            Self::WrongSpace => f.write_str("different_address_space"),
            Self::ProjectionBudget => f.write_str("projection_budget"),
            Self::Locked => f.write_str("locked"),
            Self::Poisoned => f.write_str("poisoned"),
            Self::Overflow => f.write_str("overflow"),
            Self::Watch => f.write_str("watch_error"),
            Self::Unreadable => f.write_str("canonical_unreadable"),
            Self::Before(status) => write!(f, "before:{status:?}"),
            Self::After(status) => write!(f, "after:{status:?}"),
        }
    }
}

struct SourceMiss {
    offset: u64,
    upload: Option<(u64, UploadMiss)>,
    cpu: Option<(u64, Range<u64>, CpuMiss)>,
    small: &'static str,
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct WordMiss {
    fragment: Range<u64>,
    pending: bool,
    unknown_write: bool,
    source: Option<SourceMiss>,
}

impl fmt::Display for WordMiss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "fragment={:#x?} pending={} unknown_write={}",
            self.fragment, self.pending, self.unknown_write
        )?;
        if let Some(source) = &self.source {
            write!(
                f,
                " original_offset={:#x} small_snapshot={}",
                source.offset, source.small
            )?;
            if let Some((at, failure)) = &source.upload {
                write!(f, " upload_bda={at:#x} upload_status={failure:?}")?;
            } else {
                f.write_str(" upload=absent")?;
            }
            if let Some((at, coverage, fault)) = &source.cpu {
                write!(
                    f,
                    " cpu={at:#x} cpu_stamp={coverage:#x?} cpu_status={fault}"
                )?;
            } else {
                f.write_str(" cpu_stamp=absent")?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct RetainedProof {
    pub memo: bool,
    pub small_seed: bool,
    pub projected: bool,
}

impl View {
    fn new(source: Source, start: u64) -> Self {
        Self {
            source: Arc::new(source),
            delta: 0u64.wrapping_sub(start),
            event: None,
        }
    }

    fn read(
        &self,
        memo: &RefCell<Memo>,
        loan: &mut WordLoan<'_>,
        address: u64,
        out: &mut [u8],
        proof: &mut RetainedProof,
    ) -> Result<(), SourceMiss> {
        let offset = address.wrapping_add(self.delta);
        match &*self.source {
            Source::UnknownEvent => Err(SourceMiss {
                offset,
                upload: None,
                cpu: None,
                small: "unknown_event",
            }),
            Source::Repeat(bytes) => {
                for (i, byte) in out.iter_mut().enumerate() {
                    *byte = bytes[((offset as usize & 3) + i) % 4];
                }
                Ok(())
            }
            Source::Snapshot(bytes) => {
                let start = usize::try_from(offset).ok();
                if let Some(start) = start
                    && let Some(slice) = start
                        .checked_add(out.len())
                        .and_then(|end| bytes.get(start..end))
                {
                    out.copy_from_slice(slice);
                    Ok(())
                } else {
                    Err(SourceMiss {
                        offset,
                        upload: None,
                        cpu: None,
                        small: "outside_snapshot",
                    })
                }
            }
            Source::Bytes {
                upload,
                original,
                small,
            } => {
                if loan.projected(&self.source, offset, out) {
                    proof.projected = true;
                    if !loan.remember(&self.source, offset, out) {
                        memo.borrow_mut().remember(&self.source, offset, out);
                    }
                    return Ok(());
                }
                if memo.borrow().read(&self.source, offset, out) {
                    proof.memo = true;
                    loan.remember(&self.source, offset, out);
                    return Ok(());
                }
                if small.read(offset, out).is_some() {
                    if !loan.remember(&self.source, offset, out) {
                        memo.borrow_mut().remember(&self.source, offset, out);
                    }
                    proof.small_seed = true;
                    return Ok(());
                }
                let upload = if let Some(upload) = upload {
                    match upload.read(offset, out) {
                        Ok(()) => {
                            if !loan.remember(&self.source, offset, out) {
                                memo.borrow_mut().remember(&self.source, offset, out);
                            }
                            return Ok(());
                        }
                        Err(fault) => Some((upload.source_address(), fault)),
                    }
                } else {
                    None
                };
                let mut miss = SourceMiss {
                    offset,
                    upload,
                    cpu: None,
                    small: small.status(),
                };
                if let Some(seed) = original {
                    match seed.read(loan, offset, out) {
                        Ok(()) => {
                            loan.completed_read();
                            if !loan.remember(&self.source, offset, out) {
                                memo.borrow_mut().remember(&self.source, offset, out);
                            }
                            return Ok(());
                        }
                        Err(fault) => {
                            let (start, size) = seed.stamp.range();
                            let start = start.get();
                            miss.cpu = Some((
                                seed.start.saturating_add(offset),
                                start..start + size,
                                fault,
                            ));
                        }
                    }
                }
                Err(miss)
            }
        }
    }
}

pub(in crate::graphics::guest_memory) struct SeedRange {
    pub range: Range<u64>,
    pub(super) start: u64,
    space: Weak<Mutex<memory::AddressSpace>>,
    upload: Option<UploadWitness>,
    proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
    small: SmallSeed,
}

impl SeedRange {
    pub fn new(
        range: Range<u64>,
        cpu_start: u64,
        space: &SharedSpace,
        upload: Option<UploadWitness>,
        proofs: Vec<(Range<u64>, Arc<CpuSourceStamp>)>,
        small: SmallSeed,
    ) -> Self {
        Self {
            range,
            start: cpu_start,
            space: Arc::downgrade(space),
            upload,
            proofs,
            small,
        }
    }
}

impl Words {
    /// Batch-verify strided spans and expected `(bda, word)` pairs under one
    /// `direct_coherent` read-lock acquisition, falling back to `read_checked`
    /// only when a word is pending, shadowed, or outside direct-coherent pools.
    pub fn verify_words_and_strided(
        &self,
        pending: &Self,
        loan: &mut WordLoan<'_>,
        strided: &[(u64, u32, u64)],
        words: &[(u64, u32)],
    ) -> bool {
        if let Some(ok) = direct_coherent::verify_direct_batch(&pending.0, strided, words) {
            return ok;
        }
        for &(phys, step, count) in strided {
            if !self.visit_direct_strided(pending, phys, step, count, None) {
                return false;
            }
        }
        for &(bda, expected) in words {
            let Ok((actual, _)) = self.read_checked(pending, loan, bda) else {
                return false;
            };
            if actual != expected {
                return false;
            }
        }
        true
    }

    /// Bulk fast path for contiguous strided reads in a direct-coherent pool
    /// with no pending or in-flight/image shadows overlapping `physical..end`.
    /// Returns `false` without invoking `accept` to fall back to `read_checked`.
    pub fn visit_direct_strided(
        &self,
        pending: &Self,
        physical: u64,
        step: u32,
        count: u64,
        accept: Option<&mut dyn FnMut(u32)>,
    ) -> bool {
        if count == 0 {
            return true;
        }
        let Some(end) = (count - 1)
            .checked_mul(u64::from(step))
            .and_then(|span| physical.checked_add(span))
            .and_then(|v| v.checked_add(4))
        else {
            return false;
        };
        if pending.0.any_overlap(physical..end) {
            return false;
        }
        direct_coherent::visit_direct_strided(physical, step, count, accept)
    }

    pub fn read_checked(
        &self,
        pending: &Self,
        loan: &mut WordLoan<'_>,
        bda: u64,
    ) -> Result<(u32, RetainedProof), WordMiss> {
        let end = bda.checked_add(4).ok_or_else(|| WordMiss {
            fragment: bda..u64::MAX,
            ..Default::default()
        })?;
        let mut bytes = [0; 4];
        let mut proof = RetainedProof::default();
        let range = bda..end;
        match pending.0.probe_covering(&range) {
            super::residency::Covering::Covered(view) => {
                return match view {
                    Some(view) => view
                        .read(&self.1, loan, bda, &mut bytes, &mut proof)
                        .map(|()| (u32::from_le_bytes(bytes), proof))
                        .map_err(|source| WordMiss {
                            pending: true,
                            unknown_write: false,
                            fragment: range,
                            source: Some(source),
                        }),
                    None => Err(WordMiss {
                        pending: true,
                        unknown_write: true,
                        fragment: range,
                        source: None,
                    }),
                };
            }
            super::residency::Covering::Disjoint => {
                if let Some(word) = direct_coherent::read_direct_u32(bda) {
                    return Ok((word, proof));
                }
                if let Some((_, view)) = self.0.at_covering(&range) {
                    return match view {
                        Some(view) => view
                            .read(&self.1, loan, bda, &mut bytes, &mut proof)
                            .map(|()| (u32::from_le_bytes(bytes), proof))
                            .map_err(|source| WordMiss {
                                pending: false,
                                unknown_write: false,
                                fragment: range,
                                source: Some(source),
                            }),
                        None => Err(WordMiss {
                            pending: false,
                            unknown_write: true,
                            fragment: range,
                            source: None,
                        }),
                    };
                }
            }
            super::residency::Covering::Partial => {}
        }
        let mut at = bda;
        let mut miss = None;
        self.0.visible(&pending.0, bda..end, |span, view| {
            if miss.is_some() {
                return;
            }
            if span.start != at {
                miss = Some(WordMiss {
                    fragment: at..span.start,
                    ..Default::default()
                });
                return;
            }
            at = span.end;
            let data = &mut bytes[(span.start - bda) as usize..(span.end - bda) as usize];
            let failure = match view {
                Some(view) => view
                    .read(&self.1, loan, span.start, data, &mut proof)
                    .map_err(Some),
                None => Err(None),
            };
            if let Err(source) = failure {
                miss = Some(WordMiss {
                    pending: pending.0.at(span.start).is_some(),
                    unknown_write: view.is_none(),
                    fragment: span,
                    source,
                });
            }
        });
        if let Some(miss) = miss {
            return Err(miss);
        }
        if at != end {
            return Err(WordMiss {
                fragment: at..end,
                ..Default::default()
            });
        }
        Ok((u32::from_le_bytes(bytes), proof))
    }

    pub fn seed(&mut self, seed: &SeedRange) {
        if let [(cpu, stamp)] = seed.proofs.as_slice() {
            let start = seed.range.start + (cpu.start - seed.start);
            let end = start + (cpu.end - cpu.start);
            if start == seed.range.start && end == seed.range.end {
                self.0.set(
                    start..end,
                    Some(View::new(
                        Source::Bytes {
                            upload: seed.upload.clone(),
                            small: seed.small.clone(),
                            original: Some(CpuSeed {
                                space: seed.space.clone(),
                                start: seed.start,
                                stamp: stamp.clone(),
                            }),
                        },
                        seed.range.start,
                    )),
                );
                return;
            }
        }
        self.0.set(
            seed.range.clone(),
            (seed.upload.is_some() || seed.small.present()).then(|| {
                View::new(
                    Source::Bytes {
                        upload: seed.upload.clone(),
                        original: None,
                        small: seed.small.clone(),
                    },
                    seed.range.start,
                )
            }),
        );
        for (cpu, stamp) in &seed.proofs {
            let start = seed.range.start + (cpu.start - seed.start);
            let end = start + (cpu.end - cpu.start);
            self.0.set(
                start..end,
                Some(View::new(
                    Source::Bytes {
                        upload: seed.upload.clone(),
                        small: seed.small.clone(),
                        original: Some(CpuSeed {
                            space: seed.space.clone(),
                            start: seed.start,
                            stamp: stamp.clone(),
                        }),
                    },
                    seed.range.start,
                )),
            );
        }
    }

    pub fn invalidate(&mut self, range: Range<u64>) {
        self.0.set(range, None);
    }

    pub fn invalidate_disjoint(&mut self, ranges: &[Range<u64>]) {
        self.0.set_disjoint(ranges, None);
    }

    pub fn retire(&mut self, range: Range<u64>) {
        self.0.remove(range);
    }

    pub fn commit(&mut self, pending: Self, receipt: Option<&nvn::Submission>) {
        self.0.merge_overlay(pending.0, |view| {
            if let Some(view) = view {
                if let (Some(event), Some(receipt)) = (&view.event, receipt) {
                    event.accepted(receipt);
                }
                true
            } else {
                false
            }
        });
    }
}
