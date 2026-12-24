//! Lock-free RCU lookup table of committed guest regions for zero-lock reads/writes.
use std::cell::Cell;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use blood_ffi::memory_regions as zb_mem;
pub(super) use zb_mem::FastRegion;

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
    static RECENT: Cell<[u64; 4]> = const { Cell::new([0, 1, 2, 3]) };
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
    fn find_region(&self, start: u64, end: u64) -> Option<&FastRegion> {
        let mut h = RECENT.get();
        for i in 0..4 {
            if let Some(r) = self.regions.get(h[i] as usize)
                && start >= r.start
                && end <= r.end
            {
                if i != 0 {
                    let hit = h[i];
                    for j in (1..=i).rev() {
                        h[j] = h[j - 1];
                    }
                    h[0] = hit;
                    RECENT.set(h);
                }
                return Some(r);
            }
        }
        let mut first = h[0];
        let mut second = h[1];
        let idx = zb_mem::find_region(&self.regions, start, end, &mut first, &mut second)?;
        RECENT.set([idx as u64, h[0], h[1], h[2]]);
        self.regions.get(idx)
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
        let len = self.regions.len();
        self.regions.push(FastRegion::default());
        let new_len = zb_mem::remove_region(&mut self.regions, len, start, end)
            .expect("remove_region headroom");
        self.regions.truncate(new_len);
    }

    fn set_region(&mut self, region: FastRegion) {
        if region.start >= region.end {
            return;
        }
        let len = self.regions.len();
        let cap_need = len + 2;
        if self.regions.len() < cap_need {
            self.regions.resize(cap_need, FastRegion::default());
        }
        let new_len = zb_mem::set_region(&mut self.regions, len, region)
            .expect("set_region headroom");
        self.regions.truncate(new_len);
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
        if region.readable == 0 {
            return false;
        }
        let src = if region.has_canonical != 0 {
            region.canonical + (address - region.start)
        } else {
            address
        };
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
        if region.writable == 0 {
            return false;
        }
        let dst = if region.has_canonical != 0 {
            region.canonical + (address - region.start)
        } else {
            address
        };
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
        if region.readable == 0 || region.writable == 0 {
            return false;
        }
        let target = if region.has_canonical != 0 {
            region.canonical + (address - region.start)
        } else {
            address
        };
        let mut raw = [0u8; 8];
        unsafe { super::cpu_io::atomic_read_bytes(target, &mut raw[..width]) };
        let next = update(u64::from_le_bytes(raw)).to_le_bytes();
        unsafe { super::cpu_io::atomic_write_bytes(target, &next[..width]) };
        true
    }
}
