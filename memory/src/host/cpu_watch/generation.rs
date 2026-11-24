//! Sparse immutable CPU generations retained at native pre-write boundaries.
use super::{Fail, HostMap, checkpoint};
use crate::PAGE_SIZE;
use crate::host::cpu_io::READ_BATCH_LIMIT;
use std::{
    collections::BTreeMap,
    io,
    mem::MaybeUninit,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

mod retirement;
use retirement::Registration;
pub(in crate::host) use retirement::Retirements;

#[derive(Debug)]
pub(in crate::host) struct GenerationMapping {
    pub identity: Arc<()>,
    pub base: u64,
    pub canonical: u64,
    pub ranges: Vec<(u64, u64)>,
}

#[derive(Debug)]
struct SavedPages {
    pages: BTreeMap<u64, Arc<Vec<u8>>>,
}

#[derive(Debug)]
pub(crate) struct ReadGeneration {
    pub(in crate::host) mappings: Vec<GenerationMapping>,
    saved: Mutex<SavedPages>,
    // Dropping the last capture owner retires only its own pending intervals.
    // The notification takes no history lock and owns no guest mappings.
    _registration: Option<Registration>,
    retained: AtomicUsize,
}

impl ReadGeneration {
    pub(in crate::host) fn new(
        mut mappings: Vec<GenerationMapping>,
        registration: Option<Registration>,
    ) -> Self {
        // Reservations are disjoint, and each capture already normalized its
        // exact ranges. Retain address order once for every later page lookup.
        mappings.sort_unstable_by_key(|mapping| mapping.base);
        let bytes = mappings.iter().fold(
            size_of::<Self>() + mappings.capacity() * size_of::<GenerationMapping>(),
            |bytes, mapping| {
                bytes.saturating_add(mapping.ranges.capacity() * size_of::<(u64, u64)>())
            },
        );
        let bytes = bytes.saturating_add(
            registration
                .as_ref()
                .map_or(0, Registration::metadata_bytes),
        );
        Self {
            mappings,
            saved: Mutex::new(SavedPages {
                pages: BTreeMap::new(),
            }),
            _registration: registration,
            retained: AtomicUsize::new(bytes),
        }
    }

    pub(crate) fn retained_len(&self) -> usize {
        self.retained.load(Ordering::Relaxed)
    }

    pub(crate) fn saved_bytes(&self) -> usize {
        self.saved
            .lock()
            .map_or(0, |saved| saved.pages.len() * PAGE_SIZE as usize)
    }

    pub(crate) fn covered_ranges(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        if start >= end {
            return Vec::new();
        }
        let first = self
            .mappings
            .partition_point(|mapping| mapping.base <= start)
            .saturating_sub(1);
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for mapping in self.mappings[first..].iter().take_while(|m| m.base < end) {
            let first = mapping.ranges.partition_point(|&(_, hi)| hi <= start);
            for &(lo, hi) in mapping.ranges[first..]
                .iter()
                .take_while(|&&(lo, _)| lo < end)
            {
                let lo = lo.max(start);
                let hi = hi.min(end);
                if let Some(previous) = ranges.last_mut().filter(|(_, last)| *last == lo) {
                    previous.1 = hi;
                } else {
                    ranges.push((lo, hi));
                }
            }
        }
        ranges
    }

    fn mapping_at(&self, address: u64) -> Option<&GenerationMapping> {
        let next = self
            .mappings
            .partition_point(|mapping| mapping.base <= address);
        self.mappings.get(next.checked_sub(1)?)
    }

    fn exact_range(&self, address: u64) -> Option<(&GenerationMapping, u64)> {
        let mapping = self.mapping_at(address)?;
        let next = mapping.ranges.partition_point(|&(_, hi)| hi <= address);
        let &(lo, hi) = mapping.ranges.get(next)?;
        (lo <= address).then_some((mapping, hi))
    }

    pub(in crate::host) fn page_source(&self, page: u64) -> Option<u64> {
        let mapping = self.mapping_at(page)?;
        let next = mapping.ranges.partition_point(|&(_, hi)| hi <= page);
        let &(lo, _) = mapping.ranges.get(next)?;
        (lo < page + PAGE_SIZE).then_some(mapping.canonical + page - mapping.base)
    }

    pub(in crate::host) fn save(&self, page: u64, bytes: Arc<Vec<u8>>) -> io::Result<()> {
        let mut saved = self
            .saved
            .lock()
            .map_err(|_| io::Error::other("CPU generation poisoned"))?;
        if let std::collections::btree_map::Entry::Vacant(entry) = saved.pages.entry(page) {
            // Conservatively charge a shared page to every independent capture
            // retaining it; clones of this capture share the same accounting.
            self.retained.fetch_add(
                bytes.capacity() + size_of::<Vec<u8>>() + 128,
                Ordering::Relaxed,
            );
            entry.insert(bytes);
        }
        Ok(())
    }

    /// Retained pages are immutable and own their bytes. Snapshot their owners
    /// under this capture's lock, then copy without the global history lock.
    pub(in crate::host) fn read_saved(
        &self,
        addr: u64,
        out: &mut [MaybeUninit<u8>],
    ) -> io::Result<bool> {
        let end = addr
            .checked_add(out.len() as u64)
            .ok_or_else(|| io::Error::other("generation read overflow"))?;
        let pages = {
            let saved = self
                .saved
                .lock()
                .map_err(|_| io::Error::other("CPU generation poisoned"))?;
            let mut pages = Vec::new();
            for page in ((addr & !(PAGE_SIZE - 1))..end).step_by(PAGE_SIZE as usize) {
                let Some(bytes) = saved.pages.get(&page) else {
                    return Ok(false);
                };
                pages.push(bytes.clone());
            }
            pages
        };
        let mut offset = (addr & (PAGE_SIZE - 1)) as usize;
        let mut rest = out;
        for bytes in pages {
            let count = rest.len().min(PAGE_SIZE as usize - offset);
            let (part, tail) = rest.split_at_mut(count);
            part.write_copy_of_slice(&bytes[offset..offset + count]);
            rest = tail;
            offset = 0;
        }
        Ok(true)
    }

    /// The caller holds the history lock through all canonical reads. Retained
    /// pages and still-protected original pages belong to this one generation.
    pub(in crate::host) fn read_into(
        &self,
        addr: u64,
        out: &mut [MaybeUninit<u8>],
    ) -> io::Result<bool> {
        let saved = self
            .saved
            .lock()
            .map_err(|_| io::Error::other("CPU generation poisoned"))?;
        let mut copies = Vec::with_capacity(READ_BATCH_LIMIT);
        let mut at = addr;
        let mut rest = out;
        while !rest.is_empty() {
            let page = at & !(PAGE_SIZE - 1);
            let offset = (at - page) as usize;
            let count = if let Some(bytes) = saved.pages.get(&page) {
                let count = rest.len().min(PAGE_SIZE as usize - offset);
                let (part, tail) = rest.split_at_mut(count);
                part.write_copy_of_slice(&bytes[offset..offset + count]);
                rest = tail;
                count
            } else {
                let Some((mapping, limit)) = self.exact_range(at) else {
                    return Ok(false);
                };
                let next_saved = saved
                    .pages
                    .range(page..)
                    .next()
                    .map_or(limit, |(&next, _)| next);
                let count = rest.len().min((limit.min(next_saved) - at) as usize);
                let (part, tail) = rest.split_at_mut(count);
                copies.push((mapping.canonical + at - mapping.base, part));
                rest = tail;
                if copies.len() == READ_BATCH_LIMIT {
                    HostMap::read_many(&mut copies)?;
                    copies.clear();
                }
                count
            };
            at += count as u64;
        }
        HostMap::read_many(&mut copies)?;
        Ok(true)
    }
}

impl HostMap {
    pub(crate) fn capture_cpu_owned_generation(
        &mut self,
        addr: u64,
        len: u64,
        promotion_limit: u64,
    ) -> Result<Option<Arc<ReadGeneration>>, Fail> {
        if len == 0 {
            return Ok(None);
        }
        let end = addr.checked_add(len).ok_or(Fail { addr, size: len })?;
        let (start, page_bytes) = checkpoint::pages(addr, end)?;
        let Ok((index, first, count)) = self.find_span(start, page_bytes) else {
            return Ok(None);
        };
        let mapping = &self.maps[index];
        let Some(shared) = mapping.shared.as_ref() else {
            return Ok(None);
        };
        if !mapping.native
            || mapping.watch_failed
            || !mapping.state.allow(first, count, false)
            || self.pinned_overlap(start, page_bytes)
        {
            return Ok(None);
        }
        let Some(guard) = self.cpu_guard() else {
            return Ok(None);
        };
        let mapping = GenerationMapping {
            identity: mapping.identity.clone(),
            base: mapping.addr,
            canonical: shared.address(0),
            ranges: vec![(addr, end)],
        };
        let captured = guard
            .capture_cpu_owned_generation(mapping, start, start + page_bytes, promotion_limit)
            .map_err(|error| {
                eprintln!("memory: CPU-owned read generation capture failed: {error}");
                Fail { addr, size: len }
            })?;
        if let Some((generation, promoted)) = captured {
            if !promoted.is_empty() {
                for (lo, hi) in promoted {
                    self.mark_cpu_dirty(lo, hi - lo);
                }
                self.maps[index].change_cpu_topology();
            }
            Ok(Some(generation))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn prepare_read_generations(&mut self, ranges: &[(u64, u64)]) -> Result<(), Fail> {
        let grouped = self.checkpoint_ranges(ranges)?;
        let mut pages = Vec::new();
        for ranges in grouped.values() {
            for &(lo, hi) in ranges {
                let (start, len) = checkpoint::pages(lo, hi)?;
                pages.push((start, start + len));
            }
        }
        checkpoint::merge(&mut pages);
        for &(lo, hi) in &pages {
            let mut at = lo;
            while at < hi {
                let (index, _) = self.locate(at).ok_or(Fail {
                    addr: at,
                    size: hi - at,
                })?;
                let end = hi.min(self.maps[index].addr + self.maps[index].len);
                self.harvest(index, at, end - at)?;
                at = end;
            }
        }
        let promoted = self
            .cpu_guard()
            .ok_or(Fail { addr: 0, size: 0 })?
            .prepare_generations(&pages)
            .map_err(|error| {
                eprintln!("memory: CPU generation preparation failed: {error}");
                Fail { addr: 0, size: 0 }
            })?;
        let count: u64 = promoted.iter().map(|&(lo, hi)| (hi - lo) / PAGE_SIZE).sum();
        for (lo, hi) in promoted {
            self.mark_cpu_dirty(lo, hi - lo);
        }
        for (&index, _) in &grouped {
            self.maps[index].change_cpu_topology();
        }
        if count != 0 {
            eprintln!(
                "memory: CPU generation native COW permanently prepared {count} imported pages; other native mappings retain async write watch"
            );
        }
        Ok(())
    }

    pub(crate) fn capture_read_generation(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<Arc<ReadGeneration>, Fail> {
        let grouped = self.checkpoint_ranges(ranges)?;
        let mut mappings = Vec::with_capacity(grouped.len());
        for (&index, ranges) in &grouped {
            let mapping = &self.maps[index];
            mappings.push(GenerationMapping {
                identity: mapping.identity.clone(),
                base: mapping.addr,
                canonical: mapping
                    .shared
                    .as_ref()
                    .ok_or(Fail {
                        addr: mapping.addr,
                        size: mapping.len,
                    })?
                    .address(0),
                ranges: ranges.clone(),
            });
        }
        let guard = self.cpu_guard().ok_or(Fail { addr: 0, size: 0 })?;
        // A history cut needs pre-write preservation, not a CPU stamp. The
        // broker protects the exact writable intersections under its history
        // lock. Leave dirty pages pending for stamp/write-watch observers;
        // newly promoted async pages are conservatively invalidated below.
        let (generation, promoted) = guard.capture_generation(mappings).map_err(|error| {
            eprintln!("memory: CPU read generation capture failed: {error}");
            Fail { addr: 0, size: 0 }
        })?;
        // Migrating unowned pages has a pre-cut registration gap. Invalidate
        // every earlier native proof, including stores made during that gap.
        for (lo, hi) in promoted {
            self.mark_cpu_dirty(lo, hi - lo);
        }
        for (&index, _) in &grouped {
            self.maps[index].change_cpu_topology();
        }
        Ok(generation)
    }

    pub(crate) fn generation_read_valid(
        &self,
        generation: &ReadGeneration,
        addr: u64,
        size: u64,
    ) -> bool {
        let Some(end) = addr.checked_add(size).filter(|_| size != 0) else {
            return false;
        };
        // Exact byte coverage is independent of page-rounded COW preservation.
        let mut at = addr;
        while at < end {
            let Some((mapping, limit)) = generation.exact_range(at) else {
                return false;
            };
            let hi = limit.min(end);
            let Some((index, _)) = self.locate(at) else {
                return false;
            };
            if !Arc::ptr_eq(&self.maps[index].identity, &mapping.identity)
                || self.maps[index].watch_failed
            {
                return false;
            }
            at = hi;
        }
        true
    }

    /// Save outstanding CPU generations before host, canonical or device
    /// mutation. Never use a post-write notification to reconstruct old bytes.
    pub(crate) fn preserve_cpu_generations(&self, addr: u64, size: u64) -> Result<(), Fail> {
        if let Some(guard) = self.cpu_guard() {
            guard.preserve_generations(addr, size).map_err(|error| {
                eprintln!(
                    "memory: CPU generation preservation {addr:#x}+{size:#x} failed: {error}"
                );
                Fail { addr, size }
            })?;
        }
        Ok(())
    }

    /// Only the unlocked, mapping-pinned guest-pointer copy may combine
    /// historical preservation with filtered synchronous write admission.
    pub(crate) fn prepare_cpu_copy_write(&self, addr: u64, size: u64) -> Result<(), Fail> {
        if let Some(guard) = self.cpu_guard() {
            guard.preserve_copy_write(addr, size).map_err(|error| {
                eprintln!("memory: CPU copy write admission {addr:#x}+{size:#x} failed: {error}");
                Fail { addr, size }
            })?;
        }
        Ok(())
    }
}
