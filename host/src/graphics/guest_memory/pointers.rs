//! Candidate discovery only. The executed shader follows the real device table
//! and validates its final address. A CPU snapshot never supplies shader data.
use super::*;
use memory::{CpuSourceStamp, GuestAddr};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

type LiveBuffer = (std::sync::Weak<pool::Pool>, std::sync::Weak<()>, u64);
struct Nomination {
    value: u64,
    owners: [LiveBuffer; 2],
}
impl Nomination {
    fn current(&self, buffers: &BufferDirectory) -> bool {
        self.owners.iter().all(|(pool, buffer, object)| {
            buffers.contains(*object, buffer) && pool.upgrade().is_some_and(|pool| pool.is_live())
        })
    }
}
#[derive(Default)]
struct PointerHistoryInner {
    words: BTreeMap<u64, Nomination>,
    fifo: std::collections::VecDeque<u64>,
}

#[derive(Default)]
pub(in crate::graphics) struct PointerHistory(RwLock<PointerHistoryInner>);
impl PointerHistory {
    /// A previous observed pointer can nominate a read-only allocation when
    /// the producer is now GPU-owned. Neither the prior value nor its bytes
    /// are installed in the shader. Its executed address must still match.
    pub fn select(
        &self,
        r: &ReadOwners,
        buffers: &BufferDirectory,
        at: u64,
        fresh: Option<u64>,
    ) -> Option<(u64, bool)> {
        {
            let inner = self.0.read().unwrap();
            let old = inner.words.get(&at).filter(|o| o.current(buffers));
            match fresh {
                None => return old.map(|o| (o.value, true)),
                Some(value) if old.is_some_and(|o| o.value == value) => {
                    return Some((value, false));
                }
                Some(_) => {}
            }
        }
        let value = fresh.unwrap();
        let pair = buffers
            .live_buffer(&r.pools, at, 8)
            .zip(buffers.live_buffer(&r.pools, value, 1));
        let mut inner = self.0.write().unwrap();
        let old = inner.words.get(&at).filter(|o| o.current(buffers));
        if old.is_none_or(|o| o.value != value) {
            if let Some((src, dst)) = pair {
                if !inner.words.contains_key(&at) {
                    if inner.fifo.len() == 4096 {
                        let evicted = inner.fifo.pop_front().unwrap();
                        inner.words.remove(&evicted);
                    }
                    inner.fifo.push_back(at);
                }
                inner.words.insert(
                    at,
                    Nomination {
                        value,
                        owners: [src, dst],
                    },
                );
            } else if let Some(entry) = inner.words.get_mut(&at) {
                entry.owners[1].1 = std::sync::Weak::new();
            }
        }
        Some((value, false))
    }
}

/// Buffer selection depends on the exact queried point. Byte captures depend
/// on the pool incarnation and CPU source stamps, not the buffer directory.
pub(in crate::graphics) struct PointerWitness {
    pools: BTreeMap<u64, std::sync::Weak<pool::Pool>>,
    queries: BTreeMap<u64, (u64, Option<pool::BufferChoice>)>,
    directory: Weak<()>,
    original_generation: u64,
    checked_generation: AtomicU64,
    absent_pools: Option<AbsentPools>,
    reads: Vec<CpuSourceStamp>,
    retry: bool,
}

struct AbsentPools {
    checked: AtomicU64,
    ranges: Vec<(u64, u64)>,
}

impl PointerWitness {
    pub fn current(&self, r: &ReadOwners, buffers: &BufferDirectory) -> bool {
        if self.retry
            || !self
                .pools
                .values()
                .all(|p| p.upgrade().is_some_and(|p| p.is_live()))
        {
            return false;
        }
        if !self.queries.is_empty() && !self.directory_current(r, buffers) {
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

    fn directory_current(&self, r: &ReadOwners, buffers: &BufferDirectory) -> bool {
        if self.directory.as_ptr() != Arc::as_ptr(buffers.history()) {
            return false;
        }
        let generation = buffers.generation();
        if self.original_generation == generation
            || self.checked_generation.load(Ordering::Relaxed) == generation
        {
            return true;
        }
        // Both older and newer snapshots can differ at exactly the queried
        // points. Never consult a live mutable directory during capture or
        // promote a choice against anything but the consumer's admitted book.
        if !self.queries.iter().all(|(&ptr, (serial, choice))| {
            r.pools
                .find(ptr, 1)
                .is_some_and(|pool| pool.serial == *serial && buffers.matches(pool, ptr, choice))
        }) {
            return false;
        }
        self.checked_generation.store(generation, Ordering::Relaxed);
        true
    }
}
impl ReadOwners {
    pub(in crate::graphics) fn pointer_witness(&self, buffers: &BufferDirectory) -> PointerWitness {
        PointerWitness {
            pools: BTreeMap::new(),
            queries: BTreeMap::new(),
            directory: Arc::downgrade(buffers.history()),
            original_generation: buffers.generation(),
            checked_generation: AtomicU64::new(buffers.generation()),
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
        buffers: &BufferDirectory,
        ptr: u64,
        witness: &mut PointerWitness,
    ) -> Option<(u64, u64)> {
        if let Some((_, choice)) = witness.queries.get(&ptr) {
            return choice.as_ref().map(pool::BufferChoice::bounds);
        }
        let pool = self.pointer_pool(ptr, 1, witness)?;
        let choice = buffers.choice(pool, ptr);
        let bounds = choice.as_ref().map(pool::BufferChoice::bounds);
        witness.queries.insert(ptr, (pool.serial, choice));
        bounds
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
                && !self.authority.canonical_operand(addr, size)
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
