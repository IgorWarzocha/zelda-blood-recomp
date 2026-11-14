//! Copy-on-write pool catalogues share untouched release envelopes across jobs.
use super::*;
use crate::native::virtual_pool::{PoolInfo, Span};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Default)]
pub(in crate::native::asynchronous::snapshots) struct Catalog {
    pub(super) pools: BTreeMap<u64, Arc<Pool>>,
}

pub(super) struct Pool {
    pub object: u64,
    pub info: PoolInfo,
    pub ranges: Vec<Release>,
    pub index: index::Index,
    pub cpu_ranges: Vec<(::memory::GuestAddr, u64)>,
    payloads: Vec<Arc<Vec<u8>>>,
}

#[derive(Clone)]
pub(super) struct Release {
    pub snapshot: Snapshot,
    pub epoch: u64,
}

impl Release {
    pub(super) fn slice(&self, start: u64, end: u64) -> Snapshot {
        let mut snapshot = self.snapshot.clone();
        let lo = (start - snapshot.offset) as usize;
        let hi = (end - snapshot.offset) as usize;
        snapshot.offset = start;
        snapshot.bytes.offset += lo;
        snapshot.bytes.size = hi - lo;
        if let Some(proof) = &mut snapshot.cpu_proof {
            proof.address += lo as u64;
        }
        snapshot.cpu_changed = snapshot
            .cpu_changed
            .iter()
            .filter_map(|range| {
                let start = range.start.max(lo);
                let end = range.end.min(hi);
                (start < end).then(|| start - lo..end - lo)
            })
            .collect();
        snapshot
    }
}

impl Catalog {
    pub(super) fn replace(
        &self,
        object: u64,
        info: PoolInfo,
        span: Span,
        captured: Vec<Snapshot>,
        epoch: u64,
    ) -> Result<Self, Error> {
        let mut next = self.clone();
        let mut ranges = Vec::new();
        if let Some(old) = self.pools.get(&info.serial) {
            for release in &old.ranges {
                let start = release.snapshot.offset;
                let end = start + release.snapshot.bytes.len() as u64;
                if end <= span.offset || start >= span.offset + span.size {
                    ranges.push(release.clone());
                    continue;
                }
                for (lo, hi) in [
                    (start, end.min(span.offset)),
                    (start.max(span.offset + span.size), end),
                ] {
                    if lo < hi {
                        ranges.push(Release {
                            snapshot: release.slice(lo, hi),
                            epoch: release.epoch,
                        });
                    }
                }
            }
        }
        // An opaque superseding release still removes old authority exactly.
        ranges.extend(
            captured
                .into_iter()
                .map(|snapshot| Release { snapshot, epoch }),
        );
        ranges.sort_unstable_by_key(|r| r.snapshot.offset);
        if ranges.is_empty() {
            next.pools.remove(&info.serial);
            return Ok(next);
        }
        let snapshots: Vec<_> = ranges.iter().map(|r| r.snapshot.clone()).collect();
        let index = index::Index::build(&snapshots);
        let mut payloads = Vec::new();
        let mut seen = HashSet::new();
        let mut cpu_ranges: Vec<(::memory::GuestAddr, u64)> = Vec::new();
        for snapshot in &snapshots {
            let payload = &snapshot.bytes.bytes;
            if seen.insert(Arc::as_ptr(payload) as usize) {
                payloads.push(payload.clone());
            }
            let address = snapshot.cpu_proof.as_ref().ok_or(Error::Argument)?.address;
            let size = snapshot.bytes.len() as u64;
            if let Some(last) = cpu_ranges
                .last_mut()
                .filter(|last| last.0.get() + last.1 == address)
            {
                last.1 += size;
            } else {
                cpu_ranges.push((::memory::GuestAddr::new(address), size));
            }
        }
        next.pools.insert(
            info.serial,
            Arc::new(Pool {
                object,
                info,
                ranges,
                index,
                cpu_ranges,
                payloads,
            }),
        );
        Ok(next)
    }

    pub(super) fn retained_len(&self, sources: &mut HashSet<usize>) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            + 512
            + self.pools.len() * 4 * std::mem::size_of::<(u64, Arc<Pool>)>();
        for pool in self.pools.values() {
            if !sources.insert(Arc::as_ptr(pool) as usize) {
                continue;
            }
            bytes += std::mem::size_of::<Pool>()
                + pool.index.retained_len()
                + pool.ranges.capacity() * std::mem::size_of::<Release>()
                + pool.cpu_ranges.capacity() * std::mem::size_of::<(::memory::GuestAddr, u64)>()
                + pool.payloads.capacity() * std::mem::size_of::<Arc<Vec<u8>>>();
            for release in &pool.ranges {
                bytes += release.snapshot.cpu_changed.capacity()
                    * std::mem::size_of::<std::ops::Range<usize>>();
            }
            for payload in &pool.payloads {
                if sources.insert(Arc::as_ptr(payload) as usize) {
                    bytes += payload.len();
                }
            }
        }
        bytes
    }
}
