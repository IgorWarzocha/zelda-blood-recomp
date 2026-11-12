//! Exact input witnesses own native residency; eviction is not physical release.
use super::CapturedInputPart;
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, Weak},
};
const BYTES: u64 = 128 * 1024 * 1024;
const ENTRIES: usize = 4096;

#[derive(Clone)]
pub(super) struct Source {
    // Keep identity allocation alive against ABA, not the captured Vec payload.
    // The native snapshot already owns the copied bytes independently.
    bytes: Weak<Vec<u8>>,
    pub offset: usize,
    pub size: usize,
    pub output: Range<u64>,
}

impl Source {
    pub(super) fn from_part(part: &CapturedInputPart) -> Self {
        Self {
            bytes: Arc::downgrade(&part.bytes),
            offset: part.offset,
            size: (part.output.end - part.output.start) as usize,
            output: part.output.clone(),
        }
    }
    fn same_bytes(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.bytes, &other.bytes)
            && self.offset == other.offset
            && self.size == other.size
    }
}

pub(super) enum Key {
    Source(Source),
    Mixed {
        address: u64,
        size: u64,
        cpu: Vec<Source>,
        gpu: Vec<(Range<u64>, (u64, u64, u64))>,
        versions: Vec<(u64, u64, u64, u64)>,
        owners: Vec<Range<u64>>,
    },
}

impl Key {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Source(a), Self::Source(b)) => a.same_bytes(b),
            (
                Self::Mixed {
                    address: a,
                    size: az,
                    cpu: ac,
                    gpu: ag,
                    versions: av,
                    owners: ao,
                },
                Self::Mixed {
                    address: b,
                    size: bz,
                    cpu: bc,
                    gpu: bg,
                    versions: bv,
                    owners: bo,
                },
            ) => {
                a == b
                    && az == bz
                    && ag == bg
                    && av == bv
                    && ao == bo
                    && ac.len() == bc.len()
                    && ac
                        .iter()
                        .zip(bc)
                        .all(|(a, b)| a.output == b.output && a.same_bytes(b))
            }
            _ => false,
        }
    }
}

struct Entry {
    key: Key,
    buffer: u64,
    bytes: u64,
}
#[derive(Default)]
pub(in crate::native::replay) struct Cache {
    pub(super) chunks: super::chunks::Chunks,
    entries: VecDeque<Entry>,
    oversized: Option<Entry>,
    transient_sources: VecDeque<(Source, u64)>,
    bytes: u64,
    pub(super) hits: u64,
    pub(super) uploads: u64,
    pub(super) upload_bytes: u64,
    pub(super) compositions: u64,
    pub(super) uncached: u64,
    pub(super) gpu_only: u64,
}

impl Cache {
    pub(super) fn get(&mut self, key: &Key, transients: &[u64]) -> Option<u64> {
        // These IDs belong to this operation, not the persistent cache. A
        // destroyed ID must never survive into a later operation's lookup.
        self.transient_sources
            .retain(|(_, id)| transients.contains(id));
        let id = if let Some(index) = self.entries.iter().rposition(|e| e.key.same(key)) {
            let entry = self.entries.remove(index)?;
            let id = entry.buffer;
            self.entries.push_back(entry);
            id
        } else if let Some(entry) = self.oversized.as_ref().filter(|e| e.key.same(key)) {
            entry.buffer
        } else if let Key::Source(source) = key {
            self.transient_sources
                .iter()
                .find(|(old, _)| old.same_bytes(source))?
                .1
        } else {
            return None;
        };
        self.hits += 1;
        if self.hits.is_power_of_two() {
            eprintln!(
                "nvn: queued input native_hits={} cpu_uploads={} cpu_upload_bytes={} gpu_compositions={} uncached_compositions={} canonical_gpu_only={}",
                self.hits,
                self.uploads,
                self.upload_bytes,
                self.compositions,
                self.uncached,
                self.gpu_only
            );
        }
        Some(id)
    }

    pub(super) fn insert(&mut self, key: Key, buffer: u64, bytes: u64, transients: &mut Vec<u64>) {
        if bytes > BYTES {
            if matches!(key, Key::Source(_)) {
                // Keep one working oversized immutable input, rather than
                // allocating it on every command solely because it cannot fit
                // the small-slice cache. Replaced owners retire normally.
                if let Some(old) = self.oversized.replace(Entry { key, buffer, bytes }) {
                    transients.push(old.buffer);
                    if let Key::Source(source) = old.key {
                        if self.transient_sources.len() >= ENTRIES {
                            self.transient_sources.pop_front();
                        }
                        self.transient_sources.push_back((source, old.buffer));
                    }
                }
            } else {
                transients.push(buffer);
            }
            return;
        }
        while self.bytes + bytes > BYTES || self.entries.len() >= ENTRIES {
            let Some(entry) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= entry.bytes;
            // Another prepared descriptor can already name this ID. Body-end
            // retirement records those consumers before Vulkan physical release.
            transients.push(entry.buffer);
        }
        self.bytes += bytes;
        self.entries.push_back(Entry { key, buffer, bytes });
    }
}
