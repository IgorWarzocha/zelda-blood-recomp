//! 2-level GPU page table translating 40-bit guest GPU VAs to 4 KiB-aligned host BDAs.
//!
//! Geometry: `[0 .. 0x90_0000_0000)` (576 GiB)
//! - L1 directory: 36,864 entries x 8B = 288 KiB (`va >> 24`, 16 MiB per slot).
//! - L2 leaves: 4,096 entries x 8B = 32 KiB (`(va >> 12) & 0xFFF`, 4 KiB per slot),
//!   allocated lazily per non-16 MiB active L1 slot.
//! - Shadow copies live in cached host RAM so `map`, `unmap`, and `translate_host`
//!   never read from Write-Combining ReBAR memory.
use crate::{
    Error, PhysicalReadRole, PhysicalSlice, PhysicalUse,
    allocation::{Buffer, Span},
    context::Context,
};
use platform::fast_hash::FastHashMap;
use std::{
    ptr::NonNull,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering, fence},
    },
};

pub const PTE_VALID: u64 = 0x1;
pub const PTE_LARGE_16M: u64 = 0x2;
pub const PTE_READ: u64 = 0x4;
pub const PTE_WRITE: u64 = 0x8;
pub const PAGE_SIZE: u64 = 4096;
pub const LARGE_PAGE_SIZE: u64 = 16 << 20;
pub const L1_ENTRIES: u32 = 36_864;
pub const L2_ENTRIES: usize = 4_096;
const PTE_ADDR_MASK: u64 = !0xFFF;
const PTE_PERM_MASK: u64 = PTE_READ | PTE_WRITE;

pub struct PageTable {
    ctx: Arc<Context>,
    l1_buffer: Arc<Buffer>,
    l1_ptr: NonNull<AtomicU64>,
    l1_entries: u32,
    state: RwLock<State>,
}

// SAFETY: `l1_ptr` and every `L2Leaf::ptr` point into persistently mapped coherent
// `Buffer` allocations kept alive by their sibling `Arc<Buffer>` fields; mutations
// are serialized by `state: RwLock<State>`.
unsafe impl Send for PageTable {}
unsafe impl Sync for PageTable {}

struct State {
    l1_shadow: Box<[u64]>,
    l2_leaves: FastHashMap<usize, L2Leaf>,
}

struct L2Leaf {
    buffer: Arc<Buffer>,
    ptr: NonNull<AtomicU64>,
    shadow: Box<[u64]>,
    live_entries: usize,
}

unsafe impl Send for L2Leaf {}
unsafe impl Sync for L2Leaf {}

impl L2Leaf {
    fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let bytes = (L2_ENTRIES as u64) * 8;
        let buffer = Buffer::page_table(ctx, bytes)?;
        assert_eq!(
            buffer.address & 0xFFF,
            0,
            "L2 page table BDA must be 4 KiB aligned: {:#x}",
            buffer.address
        );
        let mapped = buffer.memory.mapped()?;
        assert_eq!(
            (mapped.as_ptr() as usize) % std::mem::align_of::<AtomicU64>(),
            0
        );
        unsafe {
            std::ptr::write_bytes(mapped.as_ptr(), 0, bytes as usize);
        }
        Ok(Self {
            buffer,
            ptr: mapped.cast::<AtomicU64>(),
            shadow: vec![0u64; L2_ENTRIES].into_boxed_slice(),
            live_entries: 0,
        })
    }

    #[inline]
    fn write_pte(&mut self, index: usize, pte: u64) {
        let was_valid = self.shadow[index] & PTE_VALID != 0;
        let now_valid = pte & PTE_VALID != 0;
        if !was_valid && now_valid {
            self.live_entries += 1;
        } else if was_valid && !now_valid {
            self.live_entries = self.live_entries.saturating_sub(1);
        }
        self.shadow[index] = pte;
        // SAFETY: `index < L2_ENTRIES`, `ptr` points to `L2_ENTRIES` aligned `u64`s.
        unsafe {
            (&*self.ptr.as_ptr().add(index)).store(pte, Ordering::Relaxed);
        }
    }
}

#[inline]
fn flush_wc_writes() {
    fence(Ordering::Release);
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::x86_64::_mm_sfence();
    }
}

impl PageTable {
    pub(crate) fn new(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        Self::with_entries(ctx, L1_ENTRIES)
    }

    /// Create a tiny private page table (e.g. for `SceneCompaction`) covering
    /// `l1_entries` 16 MiB slots, populated with `(guest, host_bda, size, perm_bits)`.
    pub(crate) fn new_tiny(
        ctx: &Arc<Context>,
        l1_entries: u32,
        mappings: &[(u64, u64, u64, u64)],
    ) -> Result<Arc<Self>, Error> {
        let table = Self::with_entries(ctx, l1_entries.max(1))?;
        for &(guest, host_bda, size, perm_bits) in mappings {
            table.map(guest, host_bda, size, perm_bits)?;
        }
        Ok(table)
    }

    fn with_entries(ctx: &Arc<Context>, l1_entries: u32) -> Result<Arc<Self>, Error> {
        let bytes = u64::from(l1_entries) * 8;
        let l1_buffer = Buffer::page_table(ctx, bytes)?;
        assert_eq!(
            l1_buffer.address & 0xFFF,
            0,
            "L1 page table BDA must be 4 KiB aligned: {:#x}",
            l1_buffer.address
        );
        let mapped = l1_buffer.memory.mapped()?;
        assert_eq!(
            (mapped.as_ptr() as usize) % std::mem::align_of::<AtomicU64>(),
            0
        );
        unsafe {
            std::ptr::write_bytes(mapped.as_ptr(), 0, bytes as usize);
        }
        flush_wc_writes();
        Ok(Arc::new(Self {
            ctx: ctx.clone(),
            l1_buffer,
            l1_ptr: mapped.cast::<AtomicU64>(),
            l1_entries,
            state: RwLock::new(State {
                l1_shadow: vec![0u64; l1_entries as usize].into_boxed_slice(),
                l2_leaves: FastHashMap::default(),
            }),
        }))
    }

    pub fn address(&self) -> u64 {
        self.l1_buffer.address
    }

    pub fn l1_entries(&self) -> u32 {
        self.l1_entries
    }

    /// Retain the L1 and any L2 backing buffers as private read-only uses for
    /// short-lived private page tables (`SceneCompaction`).
    pub fn physical_uses(&self) -> Vec<PhysicalUse> {
        let state = self.state.read().unwrap();
        let mut uses = Vec::with_capacity(1 + state.l2_leaves.len());
        uses.push(PhysicalUse {
            range: PhysicalSlice::private(
                Span {
                    buffer: self.l1_buffer.clone(),
                    offset: 0,
                    len: self.l1_buffer.size,
                },
                false,
            ),
            write: false,
            read_role: PhysicalReadRole::Private,
        });
        for leaf in state.l2_leaves.values() {
            uses.push(PhysicalUse {
                range: PhysicalSlice::private(
                    Span {
                        buffer: leaf.buffer.clone(),
                        offset: 0,
                        len: leaf.buffer.size,
                    },
                    false,
                ),
                write: false,
                read_role: PhysicalReadRole::Private,
            });
        }
        uses
    }

    #[inline]
    fn write_l1(&self, state: &mut State, l1_idx: usize, pte: u64) {
        state.l1_shadow[l1_idx] = pte;
        // SAFETY: `l1_idx < self.l1_entries`, `l1_ptr` points to `l1_entries` aligned `u64`s.
        unsafe {
            (&*self.l1_ptr.as_ptr().add(l1_idx)).store(pte, Ordering::Release);
        }
    }

    pub fn map(&self, guest: u64, host_bda: u64, size: u64, perm_bits: u64) -> Result<(), Error> {
        assert_eq!(
            (guest | size) & 0xFFF,
            0,
            "PageTable::map requires 4 KiB alignment: guest={guest:#x} size={size:#x}"
        );
        assert_eq!(
            host_bda & 0xFFF,
            0,
            "PageTable::map requires 4 KiB host BDA alignment: host_bda={host_bda:#x}"
        );
        if size == 0 {
            return Err(Error::Invalid("empty page table mapping"));
        }
        let limit = u64::from(self.l1_entries) << 24;
        let end = guest.checked_add(size).ok_or(Error::Address(guest))?;
        if end > limit {
            return Err(Error::Address(guest));
        }
        let perm = perm_bits & PTE_PERM_MASK;
        let mut state = self.state.write().unwrap();
        let mut va = guest;
        let mut host = host_bda;
        let mut rem = size;
        while rem > 0 {
            let l1_idx = (va >> 24) as usize;
            let offset_in_l1 = va & (LARGE_PAGE_SIZE - 1);
            if offset_in_l1 == 0 && rem >= LARGE_PAGE_SIZE {
                let pte = host | PTE_VALID | PTE_LARGE_16M | perm;
                self.write_l1(&mut state, l1_idx, pte);
                state.l2_leaves.remove(&l1_idx);
                va += LARGE_PAGE_SIZE;
                host += LARGE_PAGE_SIZE;
                rem -= LARGE_PAGE_SIZE;
                continue;
            }
            let chunk = rem.min(LARGE_PAGE_SIZE - offset_in_l1);
            let start_l2 = (offset_in_l1 >> 12) as usize;
            let count_l2 = (chunk >> 12) as usize;
            let existing = state.l1_shadow[l1_idx];
            if existing & PTE_VALID != 0 && existing & PTE_LARGE_16M != 0 {
                // Split existing 16 MiB large entry cleanly into an L2 leaf before
                // overwriting the requested subrange.
                let mut leaf = L2Leaf::new(&self.ctx)?;
                let old_base = existing & PTE_ADDR_MASK;
                let old_perm = existing & PTE_PERM_MASK;
                for i in 0..L2_ENTRIES {
                    leaf.write_pte(i, (old_base + (i as u64) * PAGE_SIZE) | PTE_VALID | old_perm);
                }
                for k in 0..count_l2 {
                    leaf.write_pte(
                        start_l2 + k,
                        (host + (k as u64) * PAGE_SIZE) | PTE_VALID | perm,
                    );
                }
                flush_wc_writes();
                let l1_pte = leaf.buffer.address | PTE_VALID;
                self.write_l1(&mut state, l1_idx, l1_pte);
                state.l2_leaves.insert(l1_idx, leaf);
            } else if let Some(leaf) = state.l2_leaves.get_mut(&l1_idx) {
                for k in 0..count_l2 {
                    leaf.write_pte(
                        start_l2 + k,
                        (host + (k as u64) * PAGE_SIZE) | PTE_VALID | perm,
                    );
                }
            } else {
                let mut leaf = L2Leaf::new(&self.ctx)?;
                for k in 0..count_l2 {
                    leaf.write_pte(
                        start_l2 + k,
                        (host + (k as u64) * PAGE_SIZE) | PTE_VALID | perm,
                    );
                }
                flush_wc_writes();
                let l1_pte = leaf.buffer.address | PTE_VALID;
                self.write_l1(&mut state, l1_idx, l1_pte);
                state.l2_leaves.insert(l1_idx, leaf);
            }
            va += chunk;
            host += chunk;
            rem -= chunk;
        }
        flush_wc_writes();
        Ok(())
    }

    /// Clear PTEs for `[guest .. guest + size)`. The caller (`Device::unmap`) MUST
    /// have already waited for all in-flight GPU work to complete before calling this.
    pub fn unmap(&self, guest: u64, size: u64) {
        if size == 0 {
            return;
        }
        debug_assert_eq!((guest | size) & 0xFFF, 0);
        let limit = u64::from(self.l1_entries) << 24;
        let Some(end) = guest.checked_add(size) else {
            return;
        };
        let end = end.min(limit);
        if guest >= end {
            return;
        }
        let mut state = self.state.write().unwrap();
        let mut va = guest;
        let mut rem = end - guest;
        while rem > 0 {
            let l1_idx = (va >> 24) as usize;
            let offset_in_l1 = va & (LARGE_PAGE_SIZE - 1);
            let chunk = rem.min(LARGE_PAGE_SIZE - offset_in_l1);
            let existing = state.l1_shadow[l1_idx];
            if existing & PTE_VALID == 0 {
                va += chunk;
                rem -= chunk;
                continue;
            }
            if existing & PTE_LARGE_16M != 0 {
                if offset_in_l1 == 0 && chunk == LARGE_PAGE_SIZE {
                    self.write_l1(&mut state, l1_idx, 0);
                } else {
                    // Partial unmap of a 16 MiB block: split to an L2 leaf leaving the
                    // unmapped range zeroed.
                    let start_l2 = (offset_in_l1 >> 12) as usize;
                    let end_l2 = start_l2 + (chunk >> 12) as usize;
                    match L2Leaf::new(&self.ctx) {
                        Ok(mut leaf) => {
                            let old_base = existing & PTE_ADDR_MASK;
                            let old_perm = existing & PTE_PERM_MASK;
                            for i in 0..L2_ENTRIES {
                                if i < start_l2 || i >= end_l2 {
                                    leaf.write_pte(
                                        i,
                                        (old_base + (i as u64) * PAGE_SIZE) | PTE_VALID | old_perm,
                                    );
                                }
                            }
                            if leaf.live_entries == 0 {
                                self.write_l1(&mut state, l1_idx, 0);
                            } else {
                                flush_wc_writes();
                                let l1_pte = leaf.buffer.address | PTE_VALID;
                                self.write_l1(&mut state, l1_idx, l1_pte);
                                state.l2_leaves.insert(l1_idx, leaf);
                            }
                        }
                        Err(_) => {
                            // Fail closed rather than leave a stale PTE mapped.
                            self.write_l1(&mut state, l1_idx, 0);
                        }
                    }
                }
            } else if let Some(leaf) = state.l2_leaves.get_mut(&l1_idx) {
                let start_l2 = (offset_in_l1 >> 12) as usize;
                let count_l2 = (chunk >> 12) as usize;
                for k in 0..count_l2 {
                    leaf.write_pte(start_l2 + k, 0);
                }
                if leaf.live_entries == 0 {
                    self.write_l1(&mut state, l1_idx, 0);
                    flush_wc_writes();
                    state.l2_leaves.remove(&l1_idx);
                }
            } else {
                self.write_l1(&mut state, l1_idx, 0);
            }
            va += chunk;
            rem -= chunk;
        }
        flush_wc_writes();
    }

    /// Fast CPU translation matching the GPU shader walk (`BoundSelector::visit`).
    /// `access` uses `ampere_spirv::ACCESS_READ` / `ACCESS_WRITE` bit positions.
    pub fn translate_host(&self, guest: u64, bytes: u64, access: u32) -> Option<u64> {
        if bytes == 0 {
            return None;
        }
        guest.checked_add(bytes)?;
        let l1_idx = usize::try_from(guest >> 24).ok()?;
        if l1_idx >= self.l1_entries as usize {
            return None;
        }
        let state = self.state.read().unwrap();
        let l1 = state.l1_shadow[l1_idx];
        if l1 & PTE_VALID == 0 {
            return None;
        }
        if l1 & PTE_LARGE_16M != 0 {
            let off = guest & (LARGE_PAGE_SIZE - 1);
            if off.checked_add(bytes)? > LARGE_PAGE_SIZE {
                return None;
            }
            if (((l1 as u32) >> 2) & access) != access {
                return None;
            }
            return (l1 & PTE_ADDR_MASK).checked_add(off);
        }
        let leaf = state.l2_leaves.get(&l1_idx)?;
        let l2_idx = ((guest >> 12) & 0xFFF) as usize;
        let l2 = leaf.shadow[l2_idx];
        if l2 & PTE_VALID == 0 {
            return None;
        }
        let off = guest & (PAGE_SIZE - 1);
        if off.checked_add(bytes)? > PAGE_SIZE {
            return None;
        }
        if (((l2 as u32) >> 2) & access) != access {
            return None;
        }
        (l2 & PTE_ADDR_MASK).checked_add(off)
    }

    /// Translate `[guest, guest + bytes)` to a single contiguous physical base
    /// when every covered page is valid, grants `access`, and maps contiguously.
    pub fn translate_host_contiguous(&self, guest: u64, bytes: u64, access: u32) -> Option<u64> {
        if bytes == 0 {
            return None;
        }
        let end = guest.checked_add(bytes)?;
        let state = self.state.read().unwrap();
        let mut cursor = guest;
        let mut base: Option<u64> = None;
        while cursor < end {
            let l1_idx = usize::try_from(cursor >> 24).ok()?;
            if l1_idx >= self.l1_entries as usize {
                return None;
            }
            let l1 = state.l1_shadow[l1_idx];
            if l1 & PTE_VALID == 0 {
                return None;
            }
            let (phys, span) = if l1 & PTE_LARGE_16M != 0 {
                if (((l1 as u32) >> 2) & access) != access {
                    return None;
                }
                let off = cursor & (LARGE_PAGE_SIZE - 1);
                let phys = (l1 & PTE_ADDR_MASK).checked_add(off)?;
                (phys, (LARGE_PAGE_SIZE - off).min(end - cursor))
            } else {
                let leaf = state.l2_leaves.get(&l1_idx)?;
                let l2_idx = ((cursor >> 12) & 0xFFF) as usize;
                let l2 = leaf.shadow[l2_idx];
                if l2 & PTE_VALID == 0 || (((l2 as u32) >> 2) & access) != access {
                    return None;
                }
                let off = cursor & (PAGE_SIZE - 1);
                let phys = (l2 & PTE_ADDR_MASK).checked_add(off)?;
                (phys, (PAGE_SIZE - off).min(end - cursor))
            };
            match base {
                None => base = Some(phys),
                Some(first) => {
                    if first.checked_add(cursor - guest)? != phys {
                        return None;
                    }
                }
            }
            cursor += span;
        }
        let first = base?;
        first.checked_add(bytes)?;
        Some(first)
    }
}
