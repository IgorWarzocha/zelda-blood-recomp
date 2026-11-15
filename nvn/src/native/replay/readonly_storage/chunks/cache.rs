//! Indexed immutable content ownership with constant-time source hits and LRU.
use super::CHUNK;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

const BASE_BYTES: usize = 128 * CHUNK;
const ENTRIES: usize = 4096;
const SOURCES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Source {
    allocation: usize,
    offset: usize,
}

impl Source {
    fn new(bytes: &Arc<Vec<u8>>, offset: usize) -> Self {
        Self {
            allocation: Arc::as_ptr(bytes) as usize,
            offset,
        }
    }
}

struct Witness {
    // Retaining the allocation prevents pointer reuse after its last strong
    // capture is released. It does not keep the captured payload alive.
    _capture: Weak<Vec<u8>>,
    buffer: u64,
}

struct Entry {
    hash: u64,
    bytes: Vec<u8>,
    sources: VecDeque<Source>,
    previous: Option<u64>,
    next: Option<u64>,
}

pub(in crate::native::replay::readonly_storage) struct Chunks {
    entries: HashMap<u64, Entry>,
    hashes: HashMap<u64, Vec<u64>>,
    sources: HashMap<Source, Witness>,
    oldest: Option<u64>,
    newest: Option<u64>,
    pub(super) bytes: usize,
    pub(super) budget: usize,
    pub(super) hits: u64,
    pub(super) uploads: u64,
}

impl Default for Chunks {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            hashes: HashMap::new(),
            sources: HashMap::new(),
            oldest: None,
            newest: None,
            bytes: 0,
            budget: BASE_BYTES,
            hits: 0,
            uploads: 0,
        }
    }
}

impl Chunks {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn source(&mut self, bytes: &Arc<Vec<u8>>, offset: usize) -> Option<u64> {
        let buffer = self.sources.get(&Source::new(bytes, offset))?.buffer;
        self.touch(buffer);
        self.hits += 1;
        Some(buffer)
    }

    pub(super) fn remember(&mut self, buffer: u64, bytes: &Arc<Vec<u8>>, offset: usize) {
        let source = Source::new(bytes, offset);
        let entry = self
            .entries
            .get_mut(&buffer)
            .expect("immutable chunk owner retained");
        if entry.sources.len() == SOURCES {
            if let Some(old) = entry.sources.pop_front() {
                self.sources.remove(&old);
            }
        }
        entry.sources.push_back(source);
        self.sources.insert(
            source,
            Witness {
                _capture: Arc::downgrade(bytes),
                buffer,
            },
        );
    }

    pub(super) fn get(&mut self, hash: u64, bytes: &[u8]) -> Option<u64> {
        // Hashes only select candidates. Full byte equality proves immutable
        // source reuse; it grants no destination or queued CPU authority.
        let buffer = self.hashes.get(&hash)?.iter().copied().find(|buffer| {
            self.entries
                .get(buffer)
                .is_some_and(|entry| entry.bytes == bytes)
        })?;
        self.touch(buffer);
        self.hits += 1;
        Some(buffer)
    }

    pub(super) fn insert(
        &mut self,
        hash: u64,
        bytes: &[u8],
        buffer: u64,
        transients: &mut Vec<u64>,
    ) {
        while self.bytes + bytes.len() > self.budget || self.entries.len() >= ENTRIES {
            let Some(old) = self.oldest else { break };
            self.unlink(old);
            let entry = self
                .entries
                .remove(&old)
                .expect("oldest immutable chunk retained");
            self.bytes -= entry.bytes.len();
            for source in entry.sources {
                self.sources.remove(&source);
            }
            if let Some(bucket) = self.hashes.get_mut(&entry.hash) {
                bucket.retain(|&id| id != old);
                if bucket.is_empty() {
                    self.hashes.remove(&entry.hash);
                }
            }
            // Cache eviction still joins this command's physical retirement.
            transients.push(old);
        }
        self.bytes += bytes.len();
        self.uploads += 1;
        self.entries.insert(
            buffer,
            Entry {
                hash,
                bytes: bytes.to_vec(),
                sources: VecDeque::new(),
                previous: self.newest,
                next: None,
            },
        );
        self.hashes.entry(hash).or_default().push(buffer);
        self.append(buffer);
    }

    fn unlink(&mut self, buffer: u64) {
        let entry = self.entries.get(&buffer).expect("immutable chunk retained");
        let (previous, next) = (entry.previous, entry.next);
        if let Some(previous) = previous {
            self.entries
                .get_mut(&previous)
                .expect("previous chunk retained")
                .next = next;
        } else {
            self.oldest = next;
        }
        if let Some(next) = next {
            self.entries
                .get_mut(&next)
                .expect("next chunk retained")
                .previous = previous;
        } else {
            self.newest = previous;
        }
    }

    fn append(&mut self, buffer: u64) {
        if let Some(previous) = self.newest {
            self.entries
                .get_mut(&previous)
                .expect("newest chunk retained")
                .next = Some(buffer);
        } else {
            self.oldest = Some(buffer);
        }
        self.newest = Some(buffer);
    }

    fn touch(&mut self, buffer: u64) {
        if self.newest == Some(buffer) {
            return;
        }
        self.unlink(buffer);
        let entry = self
            .entries
            .get_mut(&buffer)
            .expect("immutable chunk retained");
        entry.previous = self.newest;
        entry.next = None;
        self.append(buffer);
    }
}
