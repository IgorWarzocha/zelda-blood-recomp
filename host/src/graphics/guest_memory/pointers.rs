//! Candidate discovery only. The executed shader follows the real device table
//! and validates its final address. A CPU snapshot never supplies shader data.
use super::*;
use memory::{CpuSourceStamp, GuestAddr};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

type LiveBuffer = (std::sync::Weak<pool::Pool>, std::sync::Weak<()>);
struct Nomination {
    value: u64,
    owners: [LiveBuffer; 2],
}
impl Nomination {
    fn current(&self) -> bool {
        self.owners
            .iter()
            .all(|(p, b)| b.strong_count() != 0 && p.upgrade().is_some_and(|p| p.is_live()))
    }
}
#[derive(Default)]
pub(in crate::graphics) struct PointerHistory {
    words: BTreeMap<u64, Nomination>,
    fifo: std::collections::VecDeque<u64>,
}
impl PointerHistory {
    /// A previous observed pointer can nominate a read-only allocation when
    /// the producer is now GPU-owned. Neither the prior value nor its bytes
    /// are installed in the shader. Its executed address must still match.
    pub fn select(&mut self, r: &Resources, at: u64, fresh: Option<u64>) -> Option<(u64, bool)> {
        let old = self.words.get(&at).filter(|o| o.current());
        if let Some(value) = fresh {
            if old.is_none_or(|o| o.value != value) {
                let pair = r
                    .pools
                    .live_buffer(at, 8)
                    .zip(r.pools.live_buffer(value, 1));
                if let Some((src, dst)) = pair {
                    if !self.words.contains_key(&at) {
                        if self.fifo.len() == 4096 {
                            self.words.remove(&self.fifo.pop_front().unwrap());
                        }
                        self.fifo.push_back(at);
                    }
                    self.words.insert(
                        at,
                        Nomination {
                            value,
                            owners: [src, dst],
                        },
                    );
                } else if let Some(entry) = self.words.get_mut(&at) {
                    entry.owners[1].1 = std::sync::Weak::new();
                }
            }
            Some((value, false))
        } else {
            old.map(|o| (o.value, true))
        }
    }
}

/// Buffer selection depends on the exact queried point. Byte captures depend
/// on the pool incarnation and CPU source stamps, not the buffer directory.
pub(in crate::graphics) struct PointerWitness {
    pools: BTreeMap<u64, std::sync::Weak<pool::Pool>>,
    selections: Arc<std::sync::atomic::AtomicBool>,
    absent_pools: Option<AbsentPools>,
    reads: Vec<CpuSourceStamp>,
    retry: bool,
}

struct AbsentPools {
    checked: AtomicU64,
    ranges: Vec<(u64, u64)>,
}

impl PointerWitness {
    pub fn current(&self, r: &Resources) -> bool {
        if self.retry
            || !self.selections.load(Ordering::Acquire)
            || !self
                .pools
                .values()
                .all(|p| p.upgrade().is_some_and(|p| p.is_live()))
        {
            return false;
        }
        if let Some(absent) = &self.absent_pools
            && absent.checked.load(Ordering::Acquire) != r.pools.serial
        {
            if absent
                .ranges
                .iter()
                .any(|&(at, size)| r.pools.find(at, size).is_some())
            {
                return false;
            }
            absent.checked.store(r.pools.serial, Ordering::Release);
        }
        if self.reads.is_empty() {
            return true;
        }
        let Some(mut mem) = r.space.as_ref().and_then(|s| s.lock().ok()) else {
            return false;
        };
        let mut observation = mem.cpu_write_observation();
        self.reads.iter().all(|stamp| {
            let (at, size) = stamp.range();
            r.pointer_readable(&mem, at.get(), size)
                && mem
                    .cpu_source_unchanged_observed(stamp, &mut observation)
                    .unwrap_or(false)
        })
    }
}
impl Resources {
    pub(in crate::graphics) fn pointer_witness(&self) -> PointerWitness {
        PointerWitness {
            pools: BTreeMap::new(),
            selections: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            absent_pools: None,
            reads: Vec::new(),
            retry: false,
        }
    }
    fn pointer_pool(
        &self,
        ptr: u64,
        size: u64,
        witness: &mut PointerWitness,
    ) -> Option<&Arc<pool::Pool>> {
        let Some(p) = self.pools.find(ptr, size) else {
            witness
                .absent_pools
                .get_or_insert_with(|| AbsentPools {
                    checked: AtomicU64::new(self.pools.serial),
                    ranges: Vec::new(),
                })
                .ranges
                .push((ptr, size));
            return None;
        };
        witness
            .pools
            .entry(p.serial)
            .or_insert_with(|| Arc::downgrade(p));
        Some(p)
    }
    pub(in crate::graphics) fn buffer_owner(
        &self,
        ptr: u64,
        witness: &mut PointerWitness,
    ) -> Option<(u64, u64)> {
        let pool = self.pointer_pool(ptr, 1, witness)?;
        // A missing buffer is also a selection result. A later covering
        // insertion must revoke it, including a more-specific overlapping one.
        pool.buffer_queries.observe(ptr, &witness.selections);
        self.pools.buffer_owner(pool, ptr)
    }
    fn pointer_readable(&self, mem: &memory::AddressSpace, at: u64, len: u64) -> bool {
        let Some(end) = at.checked_add(len) else {
            return false;
        };
        let guard = mem.cpu_guard();
        let mut addr = at;
        while addr < end {
            let size = (memory::PAGE_SIZE - addr % memory::PAGE_SIZE).min(end - addr);
            if guard.as_ref().is_some_and(|g| g.overlaps(addr, size))
                && !self.canonical_operand(addr, size)
            {
                return false;
            }
            addr += size;
        }
        true
    }
    pub(in crate::graphics) fn pointer_capture(
        &self,
        at: u64,
        bytes: usize,
        witness: &mut PointerWitness,
    ) -> Result<Option<Vec<u8>>, BootFault> {
        let size = bytes as u64;
        if !self
            .pointer_pool(at, size, witness)
            .is_some_and(|p| !p.is_virtual() && p.cpu() == Some(p.address))
        {
            return Ok(None);
        }
        let space = self
            .space
            .as_ref()
            .ok_or_else(|| fault("NVN pointer table without address space"))?;
        let mut mem = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        let guest = GuestAddr::new(at);
        if !self.pointer_readable(&mem, at, size) {
            witness.retry = true;
            return Ok(None);
        }
        let Some(stamp) = mem
            .cpu_source_stamp(guest, size)
            .map_err(|detail| BootFault::Memory { detail })?
        else {
            witness.retry = true;
            return Ok(None);
        };
        let mut out = vec![0; bytes];
        mem.canonical_read(guest, &mut out)
            .map_err(|detail| BootFault::Memory { detail })?;
        if !mem
            .cpu_source_unchanged(&stamp)
            .map_err(|detail| BootFault::Memory { detail })?
        {
            witness.retry = true;
            return Ok(None);
        }
        witness.reads.push(stamp);
        Ok(Some(out))
    }
}
