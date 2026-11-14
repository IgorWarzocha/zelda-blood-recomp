//! Immutable per-page native-write observations, not an atomic enqueue boundary.
use super::{CpuWriteStamp, Fail, HostMap, checkpoint, epochs};
use crate::{GuestAddr, PAGE_SIZE};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct CpuWriteSnapshot(Arc<Snapshot>);

#[derive(Debug)]
struct Snapshot {
    mappings: Vec<MappingSnapshot>,
    retained_len: usize,
}

#[derive(Debug)]
struct MappingSnapshot {
    identity: Arc<()>,
    base: u64,
    ranges: Vec<(u64, u64)>,
    pages: Vec<epochs::Stamp>,
}

impl CpuWriteSnapshot {
    /// Compare only immutable captured epochs. No later guest bytes are read,
    /// and subsequent CPU stores do not change either side of this comparison.
    /// The caller still owns pool, canonical generation and GPU visibility proof.
    pub fn matches_stamp(&self, stamp: &CpuWriteStamp, addr: GuestAddr, size: u64) -> bool {
        let addr = addr.get();
        let Some(end) = addr.checked_add(size).filter(|_| size != 0) else {
            return false;
        };
        let Some(mapping) = self.0.mappings.iter().find(|mapping| {
            Arc::ptr_eq(&mapping.identity, &stamp.identity)
                && mapping
                    .ranges
                    .iter()
                    .any(|&(lo, hi)| lo <= addr && end <= hi)
        }) else {
            return false;
        };
        let Ok((start, len)) = checkpoint::pages(addr, end) else {
            return false;
        };
        if start < stamp.addr || start + len > stamp.addr + stamp.len {
            return false;
        }
        let first = ((start - mapping.base) / PAGE_SIZE) as usize;
        let count = (len / PAGE_SIZE) as usize;
        mapping
            .pages
            .iter()
            .any(|pages| pages.matches_subset(&stamp.epochs, first, count))
    }

    /// Shared owned metadata estimate; no guest payload or RAM pins.
    pub fn retained_len(&self) -> usize {
        self.0.retained_len
    }
}

impl HostMap {
    /// Capture each scoped page after harvesting its native writes under host
    /// map exclusion. Native stores after a page's scan are post-observation:
    /// this is neither a simultaneous multi-page image nor final-enqueue proof.
    pub fn cpu_write_observation_snapshot(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<CpuWriteSnapshot, Fail> {
        let grouped = self.checkpoint_ranges(ranges)?;
        let mut mappings = Vec::with_capacity(grouped.len());
        for (index, ranges) in grouped {
            let mut rounded = ranges
                .iter()
                .map(|&(lo, hi)| checkpoint::pages(lo, hi).map(|(at, len)| (at, at + len)))
                .collect::<Result<Vec<_>, _>>()?;
            checkpoint::merge(&mut rounded);
            let mut pages = Vec::with_capacity(rounded.len());
            for (lo, hi) in rounded {
                self.harvest(index, lo, hi - lo)?;
                let mapping = &self.maps[index];
                let first = ((lo - mapping.addr) / PAGE_SIZE) as usize;
                pages.push(
                    mapping
                        .cpu_epochs
                        .stamp(first, ((hi - lo) / PAGE_SIZE) as usize),
                );
            }
            let mapping = &self.maps[index];
            mappings.push(MappingSnapshot {
                identity: mapping.identity.clone(),
                base: mapping.addr,
                ranges,
                pages,
            });
        }
        let retained_len = mappings.iter().fold(
            std::mem::size_of::<Snapshot>().saturating_add(
                mappings
                    .capacity()
                    .saturating_mul(std::mem::size_of::<MappingSnapshot>()),
            ),
            |total, mapping| {
                total
                    .saturating_add(
                        mapping
                            .ranges
                            .capacity()
                            .saturating_mul(std::mem::size_of::<(u64, u64)>()),
                    )
                    .saturating_add(
                        mapping
                            .pages
                            .capacity()
                            .saturating_mul(std::mem::size_of::<epochs::Stamp>()),
                    )
                    .saturating_add(mapping.pages.iter().fold(0usize, |bytes, pages| {
                        bytes.saturating_add(pages.retained_len())
                    }))
            },
        );
        Ok(CpuWriteSnapshot(Arc::new(Snapshot {
            mappings,
            retained_len,
        })))
    }
}
