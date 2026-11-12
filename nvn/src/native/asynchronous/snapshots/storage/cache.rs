//! One bounded interval registry for captured and physically published CPU bytes.
use super::*;
use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Weak},
};

pub(super) const FRAGMENT_BYTES: u64 =
    crate::native::virtual_pool::PublishedSource::MAX_BYTES as u64;
const SOURCE_BYTES: usize = 128 * 1024 * 1024;
const SOURCE_ENTRIES: usize = 4096;

#[derive(Clone)]
enum Payload {
    Retained(Arc<Vec<u8>>),
    Queued(Weak<Vec<u8>>),
}

#[derive(Clone)]
pub(super) struct Source {
    pub serial: u64,
    pub offset: u64,
    payload: Payload,
    start: usize,
    pub size: usize,
    pub proof: CpuProof,
    pub version: u64,
    pub changed: Vec<std::ops::Range<usize>>,
}

impl Source {
    pub(super) fn new(
        serial: u64,
        offset: u64,
        bytes: SourceSlice,
        proof: CpuProof,
        version: u64,
        changed: Vec<std::ops::Range<usize>>,
    ) -> Self {
        let payload = if bytes.bytes.len() <= SOURCE_BYTES {
            Payload::Retained(bytes.bytes)
        } else {
            Payload::Queued(Arc::downgrade(&bytes.bytes))
        };
        Self {
            serial,
            offset,
            payload,
            start: bytes.offset,
            size: bytes.size,
            proof,
            version,
            changed,
        }
    }

    pub(super) fn bytes(&self) -> Option<SourceSlice> {
        let bytes = match &self.payload {
            Payload::Retained(bytes) => bytes.clone(),
            Payload::Queued(bytes) => bytes.upgrade()?,
        };
        Some(SourceSlice {
            bytes,
            offset: self.start,
            size: self.size,
        })
    }

    fn clip(&self, start: u64, end: u64) -> Self {
        let lo = (start - self.offset) as usize;
        let hi = (end - self.offset) as usize;
        let mut source = self.clone();
        source.offset = start;
        source.start += lo;
        source.size = hi - lo;
        source.proof.address += lo as u64;
        source.changed = self
            .changed
            .iter()
            .filter_map(|r| {
                let a = r.start.max(lo);
                let b = r.end.min(hi);
                (a < b).then(|| a - lo..b - lo)
            })
            .collect();
        source
    }

    fn identity(&self) -> usize {
        match &self.payload {
            Payload::Retained(bytes) => Arc::as_ptr(bytes) as usize,
            Payload::Queued(bytes) => bytes.as_ptr() as usize,
        }
    }
}

#[derive(Default)]
pub(in crate::native::asynchronous) struct Sources {
    entries: VecDeque<Source>,
    pub hits: u64,
    pub reads: u64,
    pub reused_bytes: u64,
    pub read_bytes: u64,
    pub published_bytes: u64,
}

impl Sources {
    pub(super) fn overlapping(&self, serial: u64, start: u64, end: u64) -> Vec<Source> {
        let mut sources: Vec<_> = self
            .entries
            .iter()
            .filter_map(|s| {
                if s.serial != serial {
                    return None;
                }
                let lo = start.max(s.offset);
                let hi = end.min(s.offset + s.size as u64);
                (lo < hi).then(|| s.clip(lo, hi))
            })
            .collect();
        sources.sort_unstable_by_key(|s| s.offset);
        sources
    }

    pub(super) fn insert(&mut self, source: Source) {
        let end = source.offset + source.size as u64;
        let mut retained = VecDeque::new();
        for old in self.entries.drain(..) {
            let old_end = old.offset + old.size as u64;
            if old.serial != source.serial || old_end <= source.offset || old.offset >= end {
                retained.push_back(old);
                continue;
            }
            if old.offset < source.offset {
                retained.push_back(old.clip(old.offset, source.offset));
            }
            if old_end > end {
                retained.push_back(old.clip(end, old_end));
            }
        }
        retained.push_back(source);
        self.entries = retained;
        while self.entries.len() > SOURCE_ENTRIES || self.retained_bytes() > SOURCE_BYTES {
            let Some(old) = self.entries.pop_front() else {
                break;
            };
            // Retire a shared envelope as a unit. Removing just one tiny slice
            // cannot release its whole retained publication allocation.
            let identity = old.identity();
            self.entries.retain(|s| s.identity() != identity);
        }
    }

    fn retained_bytes(&self) -> usize {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .map(|s| {
                let payload = match &s.payload {
                    Payload::Retained(bytes) if seen.insert(s.identity()) => bytes.len(),
                    _ => 0,
                };
                payload + s.changed.len() * std::mem::size_of::<std::ops::Range<usize>>()
            })
            .sum()
    }
}
