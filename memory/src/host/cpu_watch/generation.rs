//! Sparse immutable CPU generations retained at native pre-write boundaries.
use super::{Fail, HostMap, checkpoint};
use crate::PAGE_SIZE;
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Debug)]
pub(in crate::host) struct GenerationMapping {
    pub identity: Arc<()>,
    pub base: u64,
    pub canonical: u64,
    pub ranges: Vec<(u64, u64)>,
}

#[derive(Debug)]
pub(crate) struct ReadGeneration {
    pub(in crate::host) mappings: Vec<GenerationMapping>,
    saved: Mutex<BTreeMap<u64, Arc<Vec<u8>>>>,
    retained: AtomicUsize,
}

impl ReadGeneration {
    pub(in crate::host) fn new(mappings: Vec<GenerationMapping>) -> Self {
        let bytes = mappings.iter().fold(
            size_of::<Self>() + mappings.capacity() * size_of::<GenerationMapping>(),
            |bytes, mapping| {
                bytes.saturating_add(mapping.ranges.capacity() * size_of::<(u64, u64)>())
            },
        );
        Self {
            mappings,
            saved: Mutex::new(BTreeMap::new()),
            retained: AtomicUsize::new(bytes),
        }
    }

    pub(crate) fn retained_len(&self) -> usize {
        self.retained.load(Ordering::Relaxed)
    }

    pub(crate) fn covered_ranges(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        let mut ranges: Vec<_> = self
            .mappings
            .iter()
            .flat_map(|mapping| &mapping.ranges)
            .filter_map(|&(lo, hi)| {
                let lo = lo.max(start);
                let hi = hi.min(end);
                (lo < hi).then_some((lo, hi))
            })
            .collect();
        checkpoint::merge(&mut ranges);
        ranges
    }

    pub(in crate::host) fn page_source(&self, page: u64) -> Option<u64> {
        self.mappings.iter().find_map(|mapping| {
            mapping
                .ranges
                .iter()
                .any(|&(lo, hi)| lo < page + PAGE_SIZE && page < hi)
                .then_some(mapping.canonical + page.saturating_sub(mapping.base))
        })
    }

    pub(in crate::host) fn saved(&self, page: u64) -> io::Result<Option<Arc<Vec<u8>>>> {
        Ok(self
            .saved
            .lock()
            .map_err(|_| io::Error::other("CPU generation poisoned"))?
            .get(&page)
            .cloned())
    }

    pub(in crate::host) fn save(&self, page: u64, bytes: Arc<Vec<u8>>) -> io::Result<()> {
        let mut saved = self
            .saved
            .lock()
            .map_err(|_| io::Error::other("CPU generation poisoned"))?;
        if let std::collections::btree_map::Entry::Vacant(entry) = saved.entry(page) {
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
}

impl HostMap {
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
            let mut rounded = ranges
                .iter()
                .map(|&(lo, hi)| checkpoint::pages(lo, hi).map(|(at, len)| (at, at + len)))
                .collect::<Result<Vec<_>, _>>()?;
            checkpoint::merge(&mut rounded);
            for (lo, hi) in rounded {
                self.harvest(index, lo, hi - lo)?;
            }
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

    pub(crate) fn read_generation(
        &self,
        generation: &ReadGeneration,
        addr: u64,
        size: u64,
    ) -> Result<Option<Arc<Vec<u8>>>, Fail> {
        let Some(end) = addr.checked_add(size).filter(|_| size != 0) else {
            return Ok(None);
        };
        // Exact byte coverage is independent of page-rounded COW preservation.
        let mut at = addr;
        while at < end {
            let Some(mapping) = generation
                .mappings
                .iter()
                .find(|mapping| mapping.ranges.iter().any(|&(lo, hi)| lo <= at && at < hi))
            else {
                return Ok(None);
            };
            let hi = mapping
                .ranges
                .iter()
                .find(|&&(lo, hi)| lo <= at && at < hi)
                .unwrap()
                .1
                .min(end);
            let Some((index, _)) = self.locate(at) else {
                return Ok(None);
            };
            if !Arc::ptr_eq(&self.maps[index].identity, &mapping.identity)
                || self.maps[index].watch_failed
            {
                return Ok(None);
            }
            at = hi;
        }
        let guard = self.cpu_guard().ok_or(Fail { addr, size })?;
        guard
            .read_generation(generation, addr, size)
            .map_err(|error| {
                eprintln!("memory: CPU read generation access failed: {error}");
                Fail { addr, size }
            })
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
}
