//! Lock-free RCU lookup table of committed guest regions for zero-lock reads/writes.
use std::cell::Cell;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
pub(super) struct FastRegion {
    pub start: u64,
    pub end: u64,
    pub canonical: Option<u64>,
    pub readable: bool,
    pub writable: bool,
}

const MAX_READER_SLOTS: usize = 256;
const SLOT_WORDS: usize = MAX_READER_SLOTS / 64;

static USED_SLOTS: [AtomicU64; SLOT_WORDS] = [const { AtomicU64::new(0) }; SLOT_WORDS];

struct ThreadSlot(Option<usize>);

impl ThreadSlot {
    fn acquire() -> Self {
        for (word_idx, word) in USED_SLOTS.iter().enumerate() {
            let mut cur = word.load(Ordering::Relaxed);
            while cur != u64::MAX {
                let bit = (!cur).trailing_zeros() as usize;
                let mask = 1u64 << bit;
                match word.compare_exchange_weak(
                    cur,
                    cur | mask,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return Self(Some(word_idx * 64 + bit)),
                    Err(observed) => cur = observed,
                }
            }
        }
        Self(None)
    }
}

impl Drop for ThreadSlot {
    fn drop(&mut self) {
        if let Some(idx) = self.0 {
            let mask = 1u64 << (idx & 63);
            USED_SLOTS[idx >> 6].fetch_and(!mask, Ordering::Release);
        }
    }
}

thread_local! {
    static READER_SLOT: ThreadSlot = ThreadSlot::acquire();
    // Hints are positions only. Permissions and the canonical alias always
    // come from the current reader's protected, disjoint region table.
    static RECENT: Cell<[usize; 2]> = const { Cell::new([0, 1]) };
}

#[repr(align(64))]
struct ReaderSlot(AtomicU64);

impl ReaderSlot {
    const fn new() -> Self {
        Self(AtomicU64::new(0))
    }
}

#[derive(Default)]
struct FastSnapshot {
    regions: Box<[FastRegion]>,
}

impl FastSnapshot {
    #[inline]
    fn covering(&self, index: usize, start: u64, end: u64) -> Option<&FastRegion> {
        self.regions
            .get(index)
            .filter(|r| r.start <= start && end <= r.end)
    }

    #[inline]
    fn find_region(&self, start: u64, end: u64) -> Option<&FastRegion> {
        let [first, second] = RECENT.get();
        if let Some(region) = self.covering(first, start, end) {
            return Some(region);
        }
        if let Some(region) = self.covering(second, start, end) {
            RECENT.set([second, first]);
            return Some(region);
        }
        let index = self.regions.partition_point(|r| r.end <= start);
        let region = self.covering(index, start, end)?;
        RECENT.set([index, first]);
        Some(region)
    }
}

struct FastWriter {
    epoch: u64,
    regions: Vec<FastRegion>,
}

impl Default for FastWriter {
    fn default() -> Self {
        Self {
            epoch: 1,
            regions: Vec::new(),
        }
    }
}

impl FastWriter {
    fn snapshot(&self) -> Box<FastSnapshot> {
        Box::new(FastSnapshot {
            regions: self.regions.as_slice().into(),
        })
    }

    fn remove_region(&mut self, start: u64, end: u64) {
        if start >= end || self.regions.is_empty() {
            return;
        }
        let mut i = self.regions.partition_point(|r| r.end <= start);
        while i < self.regions.len() && self.regions[i].start < end {
            let r = self.regions[i];
            if r.start < start && r.end > end {
                let right = FastRegion {
                    start: end,
                    canonical: r.canonical.map(|c| c + (end - r.start)),
                    ..r
                };
                self.regions[i].end = start;
                self.regions.insert(i + 1, right);
                break;
            } else if r.start < start {
                self.regions[i].end = start;
                i += 1;
            } else if r.end > end {
                self.regions[i].canonical = r.canonical.map(|c| c + (end - r.start));
                self.regions[i].start = end;
                break;
            } else {
                self.regions.remove(i);
            }
        }
    }

    fn set_region(&mut self, region: FastRegion) {
        if region.start >= region.end {
            return;
        }
        self.remove_region(region.start, region.end);
        let idx = self.regions.partition_point(|r| r.start < region.start);
        self.regions.insert(idx, region);
        if idx + 1 < self.regions.len() && Self::can_merge(self.regions[idx], self.regions[idx + 1])
        {
            self.regions[idx].end = self.regions[idx + 1].end;
            self.regions.remove(idx + 1);
        }
        if idx > 0 && Self::can_merge(self.regions[idx - 1], self.regions[idx]) {
            self.regions[idx - 1].end = self.regions[idx].end;
            self.regions.remove(idx);
        }
    }

    fn can_merge(left: FastRegion, right: FastRegion) -> bool {
        left.end == right.start
            && left.readable == right.readable
            && left.writable == right.writable
            && match (left.canonical, right.canonical) {
                (None, None) => true,
                (Some(lc), Some(rc)) => lc + (left.end - left.start) == rc,
                _ => false,
            }
    }
}

struct FastReadGuard<'a> {
    slot: &'a AtomicU64,
    snap: &'a FastSnapshot,
}

impl Drop for FastReadGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.slot.store(0, Ordering::Release);
    }
}

struct Inner {
    writer: Mutex<FastWriter>,
    current: AtomicPtr<FastSnapshot>,
    epoch: AtomicU64,
    slot_hwm: AtomicUsize,
    reader_slots: Box<[ReaderSlot; MAX_READER_SLOTS]>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let ptr = self.current.load(Ordering::Relaxed);
        if !ptr.is_null() {
            // SAFETY: `Inner` owns the published `Box<FastSnapshot>` exclusively on drop.
            unsafe {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

/// Lock-free RCU view of committed guest address ranges.
#[derive(Clone)]
pub struct FastRegions(Arc<Inner>);

impl Default for FastRegions {
    fn default() -> Self {
        Self::new()
    }
}

impl FastRegions {
    pub fn new() -> Self {
        let initial = Box::into_raw(Box::new(FastSnapshot::default()));
        Self(Arc::new(Inner {
            writer: Mutex::new(FastWriter::default()),
            current: AtomicPtr::new(initial),
            epoch: AtomicU64::new(1),
            slot_hwm: AtomicUsize::new(0),
            reader_slots: Box::new([const { ReaderSlot::new() }; MAX_READER_SLOTS]),
        }))
    }

    #[inline]
    fn enter_fast_read(&self) -> Option<FastReadGuard<'_>> {
        let idx = READER_SLOT.try_with(|s| s.0).ok()??;
        let inner = &*self.0;
        if idx + 1 > inner.slot_hwm.load(Ordering::Relaxed) {
            inner.slot_hwm.fetch_max(idx + 1, Ordering::Relaxed);
        }
        let slot = &inner.reader_slots[idx].0;
        debug_assert_eq!(slot.load(Ordering::Relaxed), 0);
        let epoch = inner.epoch.load(Ordering::Acquire);
        slot.store(epoch, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::SeqCst);
        let ptr = inner.current.load(Ordering::Acquire);
        // SAFETY: `current` always points to a live `FastSnapshot` that
        // cannot be reclaimed until `slot` is cleared to 0 after `fence(SeqCst)`.
        let snap = unsafe { &*ptr };
        Some(FastReadGuard { slot, snap })
    }

    fn drain_readers(&self, target_epoch: u64) {
        std::sync::atomic::fence(Ordering::SeqCst);
        let hwm = self.0.slot_hwm.load(Ordering::Acquire);
        for slot in &self.0.reader_slots[..hwm] {
            let mut spins = 0u32;
            loop {
                let observed = slot.0.load(Ordering::Acquire);
                if observed == 0 || observed >= target_epoch {
                    break;
                }
                spins += 1;
                if spins < 64 {
                    std::hint::spin_loop();
                } else {
                    std::thread::yield_now();
                }
            }
        }
    }

    fn publish_snapshot(&self, writer: &mut FastWriter) {
        let new_epoch = writer.epoch + 1;
        writer.epoch = new_epoch;
        let new_ptr = Box::into_raw(writer.snapshot());
        let old_ptr = self.0.current.swap(new_ptr, Ordering::AcqRel);
        self.0.epoch.store(new_epoch, Ordering::Release);
        self.drain_readers(new_epoch);
        // SAFETY: `drain_readers(new_epoch)` proved no reader holds `old_ptr`.
        unsafe {
            drop(Box::from_raw(old_ptr));
        }
    }

    pub(super) fn set_region(&self, region: FastRegion) {
        let mut writer = self.0.writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.set_region(region);
        self.publish_snapshot(&mut writer);
    }

    pub(super) fn remove_region(&self, start: u64, end: u64) {
        let mut writer = self.0.writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.remove_region(start, end);
        self.publish_snapshot(&mut writer);
    }

    pub(super) fn clear(&self) {
        let mut writer = self.0.writer.lock().unwrap_or_else(|e| e.into_inner());
        writer.regions.clear();
        self.publish_snapshot(&mut writer);
    }

    /// Lock-free RCU direct guest read bypassing `AddressSpace` mutex.
    #[inline]
    pub fn try_fast_read(&self, address: u64, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        let Some(end) = address.checked_add(out.len() as u64) else {
            return false;
        };
        let Some(guard) = self.enter_fast_read() else {
            return false;
        };
        let Some(region) = guard.snap.find_region(address, end) else {
            return false;
        };
        if !region.readable {
            return false;
        }
        let src = region
            .canonical
            .map_or(address, |canon| canon + (address - region.start));
        unsafe { super::cpu_io::atomic_read_bytes(src, out) };
        true
    }

    /// Lock-free RCU direct guest write bypassing `AddressSpace` mutex.
    #[inline]
    pub fn try_fast_write(&self, address: u64, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let Some(end) = address.checked_add(data.len() as u64) else {
            return false;
        };
        let Some(guard) = self.enter_fast_read() else {
            return false;
        };
        let Some(region) = guard.snap.find_region(address, end) else {
            return false;
        };
        if !region.writable {
            return false;
        }
        let dst = region
            .canonical
            .map_or(address, |canon| canon + (address - region.start));
        unsafe { super::cpu_io::atomic_write_bytes(dst, data) };
        true
    }

    /// Lock-free RCU single-lookup little-endian read-modify-write (`width <= 8`).
    #[inline]
    pub fn try_fast_update_le(
        &self,
        address: u64,
        width: usize,
        update: impl FnOnce(u64) -> u64,
    ) -> bool {
        if width == 0 {
            return true;
        }
        if width > 8 {
            return false;
        }
        let Some(end) = address.checked_add(width as u64) else {
            return false;
        };
        let Some(guard) = self.enter_fast_read() else {
            return false;
        };
        let Some(region) = guard.snap.find_region(address, end) else {
            return false;
        };
        if !region.readable || !region.writable {
            return false;
        }
        let target = region
            .canonical
            .map_or(address, |canon| canon + (address - region.start));
        let mut raw = [0u8; 8];
        unsafe { super::cpu_io::atomic_read_bytes(target, &mut raw[..width]) };
        let next = update(u64::from_le_bytes(raw)).to_le_bytes();
        unsafe { super::cpu_io::atomic_write_bytes(target, &next[..width]) };
        true
    }
}
