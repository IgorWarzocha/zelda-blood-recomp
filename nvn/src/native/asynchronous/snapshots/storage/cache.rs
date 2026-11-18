//! One bounded interval registry for captured and physically published CPU bytes.
use super::*;
use std::sync::{Arc, Weak};
mod index;

pub(super) const FRAGMENT_BYTES: u64 =
    crate::native::virtual_pool::PublishedSource::MAX_BYTES as u64;
// Batched reads share a single envelope across independently validated pieces.
// Fit several large recurring queue inputs without charging slices as owners.
const SOURCE_BYTES: usize = 768 * 1024 * 1024;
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
    pub changed: Vec<std::ops::Range<usize>>,
}

impl Source {
    pub(super) fn new(
        serial: u64,
        offset: u64,
        bytes: SourceSlice,
        proof: CpuProof,
        changed: Vec<std::ops::Range<usize>>,
    ) -> Self {
        let payload = if bytes.bytes.capacity() <= SOURCE_BYTES {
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
        // Selection narrows; the captured native/canonical witness and its
        // mutation watermark stay original, including after repeated splits.
        let mut proof = self.proof.clone();
        proof.address += lo as u64;
        let changed = self
            .changed
            .iter()
            .filter_map(|r| {
                let a = r.start.max(lo);
                let b = r.end.min(hi);
                (a < b).then(|| a - lo..b - lo)
            })
            .collect();
        Self {
            serial: self.serial,
            offset: start,
            payload: self.payload.clone(),
            start: self.start + lo,
            size: hi - lo,
            proof,
            changed,
        }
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
    entries: index::Registry,
    pub hits: u64,
    pub reads: u64,
    pub reused_bytes: u64,
    pub read_bytes: u64,
    pub published_bytes: u64,
}

impl Sources {
    pub(super) fn record(&mut self, snapshot: &Snapshot, reused: bool) {
        let size = snapshot.bytes.len() as u64;
        if let Some(proof) = snapshot.cpu_proof.as_ref().filter(|_| !reused) {
            self.insert(Source::new(
                snapshot.serial,
                snapshot.offset,
                snapshot.bytes.clone(),
                proof.clone(),
                snapshot.cpu_changed.clone(),
            ));
        }
        if reused {
            self.hits += 1;
            self.reused_bytes += size;
        } else {
            self.reads += 1;
            self.read_bytes += size;
        }
        if (self.hits + self.reads).is_power_of_two() {
            eprintln!(
                "nvn: immutable CPU fragments hits={} reads={} reused_bytes={} read_bytes={} published_bytes={}; canonical/native proofs and exact CPU deltas retained",
                self.hits, self.reads, self.reused_bytes, self.read_bytes, self.published_bytes,
            );
        }
    }

    pub(super) fn overlapping(&self, serial: u64, start: u64, end: u64) -> Vec<Source> {
        self.entries.overlapping(serial, start, end)
    }

    pub(super) fn insert(&mut self, source: Source) {
        self.entries.insert(source);
    }

    pub(super) fn charge(&self) -> usize {
        self.entries.charge()
    }
}
