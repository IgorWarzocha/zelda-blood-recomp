//! Scoped queue-time native-write history, without retaining guest byte copies.
use super::{Fail, HostMap};
use crate::PAGE_SIZE;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug)]
pub struct CpuWriteCheckpoint(Arc<Checkpoint>);

#[derive(Debug)]
struct Checkpoint {
    mappings: Vec<MappingCheckpoint>,
    retained_len: usize,
}

impl CpuWriteCheckpoint {
    /// Owned metadata estimate; clones share it and mapping identities remain
    /// owned by their mappings. No guest byte payload is retained here.
    pub fn retained_len(&self) -> usize {
        self.0.retained_len
    }
}

#[derive(Debug)]
struct MappingCheckpoint {
    identity: Arc<()>,
    base: u64,
    clock: u64,
    ranges: Vec<(u64, u64)>,
}

impl HostMap {
    /// Harvest only the supplied readable native mappings, then retain their
    /// write clocks and exact byte coverage. This is not GPU/CPU ownership.
    pub fn cpu_write_checkpoint(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<CpuWriteCheckpoint, Fail> {
        let grouped = self.checkpoint_ranges(ranges)?;
        for (&index, ranges) in &grouped {
            let mut rounded = ranges
                .iter()
                .map(|&(lo, hi)| pages(lo, hi).map(|(start, size)| (start, start + size)))
                .collect::<Result<Vec<_>, _>>()?;
            merge(&mut rounded);
            for (lo, hi) in rounded {
                self.harvest(index, lo, hi - lo)?;
                self.mark_watched_pages(index, lo, hi);
            }
        }
        let mut mappings: Vec<_> = grouped
            .into_iter()
            .map(|(index, ranges)| {
                let mapping = &self.maps[index];
                MappingCheckpoint {
                    identity: mapping.identity.clone(),
                    base: mapping.addr,
                    clock: mapping.cpu_epochs.checkpoint(),
                    ranges,
                }
            })
            .collect();
        mappings.sort_unstable_by_key(|mapping| mapping.base);
        let retained_len = mappings.iter().fold(
            std::mem::size_of::<Checkpoint>().saturating_add(
                mappings
                    .capacity()
                    .saturating_mul(std::mem::size_of::<MappingCheckpoint>()),
            ),
            |bytes, mapping| {
                bytes.saturating_add(
                    mapping
                        .ranges
                        .capacity()
                        .saturating_mul(std::mem::size_of::<(u64, u64)>()),
                )
            },
        );
        Ok(CpuWriteCheckpoint(Arc::new(Checkpoint {
            mappings,
            retained_len,
        })))
    }

    /// A fresh native scan is mandatory even when another consumer scanned the
    /// same pages. In-range same-value/ABA writes invalidate this proof too.
    pub fn cpu_write_unchanged_since(
        &mut self,
        checkpoint: &CpuWriteCheckpoint,
        addr: u64,
        size: u64,
    ) -> Result<bool, Fail> {
        if size == 0 || !self.is_readable(addr, size) {
            return Ok(false);
        }
        let Some(end) = addr.checked_add(size) else {
            return Ok(false);
        };
        let mut at = addr;
        while at < end {
            let Some((index, _)) = self.locate(at) else {
                return Ok(false);
            };
            let mapping = &self.maps[index];
            if !mapping.native {
                return Ok(false);
            }
            let hi = end.min(mapping.addr + mapping.len);
            let previous = checkpoint
                .0
                .mappings
                .partition_point(|previous| previous.base < mapping.addr);
            let Some(previous) = checkpoint.0.mappings.get(previous) else {
                return Ok(false);
            };
            let range = previous.ranges.partition_point(|&(_, stop)| stop <= at);
            if !Arc::ptr_eq(&previous.identity, &mapping.identity)
                || !previous
                    .ranges
                    .get(range)
                    .is_some_and(|&(lo, stop)| lo <= at && hi <= stop)
            {
                return Ok(false);
            }
            let clock = previous.clock;
            let (start, len) = pages(at, hi)?;
            self.harvest(index, start, len)?;
            let mapping = &self.maps[index];
            let first = ((start - mapping.addr) / PAGE_SIZE) as usize;
            if !mapping
                .cpu_epochs
                .unchanged_since(first, (len / PAGE_SIZE) as usize, clock)
            {
                return Ok(false);
            }
            at = hi;
        }
        Ok(true)
    }

    pub(super) fn checkpoint_ranges(
        &self,
        ranges: &[(u64, u64)],
    ) -> Result<BTreeMap<usize, Vec<(u64, u64)>>, Fail> {
        let mut grouped = BTreeMap::<usize, Vec<(u64, u64)>>::new();
        for &(addr, size) in ranges {
            if size == 0 {
                continue;
            }
            let end = addr.checked_add(size).ok_or(Fail { addr, size })?;
            let mut at = addr;
            while at < end {
                let (index, _) = self.locate(at).ok_or(Fail {
                    addr: at,
                    size: end - at,
                })?;
                let mapping = &self.maps[index];
                if !mapping.native || mapping.watch_failed {
                    return Err(Fail {
                        addr: at,
                        size: end - at,
                    });
                }
                let hi = end.min(mapping.addr + mapping.len);
                let first = ((at - mapping.addr) / PAGE_SIZE) as usize;
                let last = ((hi - 1 - mapping.addr) / PAGE_SIZE) as usize;
                if !mapping.state.allow(first, last - first + 1, false) {
                    return Err(Fail {
                        addr: at,
                        size: hi - at,
                    });
                }
                grouped.entry(index).or_default().push((at, hi));
                at = hi;
            }
        }
        for ranges in grouped.values_mut() {
            merge(ranges);
        }
        Ok(grouped)
    }
}

pub(super) fn merge(ranges: &mut Vec<(u64, u64)>) {
    ranges.sort_unstable();
    let mut count = 0;
    for index in 0..ranges.len() {
        let (lo, hi) = ranges[index];
        if count != 0 && lo <= ranges[count - 1].1 {
            ranges[count - 1].1 = ranges[count - 1].1.max(hi);
        } else {
            ranges[count] = (lo, hi);
            count += 1;
        }
    }
    ranges.truncate(count);
}

pub(super) fn pages(lo: u64, hi: u64) -> Result<(u64, u64), Fail> {
    let start = lo & !(PAGE_SIZE - 1);
    let end = hi.checked_add(PAGE_SIZE - 1).ok_or(Fail {
        addr: lo,
        size: hi - lo,
    })? & !(PAGE_SIZE - 1);
    Ok((start, end - start))
}
