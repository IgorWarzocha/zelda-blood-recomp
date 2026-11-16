//! Indexed immutable content ownership with constant-time source hits and LRU.
use super::{
    CHUNK,
    content::{Content, Key},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

const BASE_BYTES: usize = 128 * CHUNK;
pub(super) const ENTRIES: usize = 4096;
const SOURCES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Source {
    allocation: usize,
    offset: usize,
    bytes: usize,
}

impl Source {
    fn new(bytes: &Arc<Vec<u8>>, offset: usize, size: usize) -> Self {
        Self {
            allocation: Arc::as_ptr(bytes) as usize,
            offset,
            bytes: size,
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
    content: u64,
    bytes: Vec<u8>,
    sources: VecDeque<Source>,
    previous: Option<u64>,
    next: Option<u64>,
}

pub(in crate::native::replay::readonly_storage) struct Chunks {
    entries: HashMap<u64, Entry>,
    content: Content,
    sources: HashMap<Source, Witness>,
    oldest: Option<u64>,
    newest: Option<u64>,
    pub(super) bytes: usize,
    pub(super) budget: usize,
    pub(super) hits: u64,
    pub(super) uploads: u64,
    pub(super) uploaded_bytes: u64,
    pub(super) small_windows: u64,
    pub(super) window: super::window::Window,
    pub(super) generation: u64,
    pub(super) window_hits: u64,
    pub(super) window_chunks: u64,
}

impl Default for Chunks {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            content: Content::default(),
            sources: HashMap::new(),
            oldest: None,
            newest: None,
            bytes: 0,
            budget: BASE_BYTES,
            hits: 0,
            uploads: 0,
            uploaded_bytes: 0,
            small_windows: 0,
            window: Default::default(),
            generation: 0,
            window_hits: 0,
            window_chunks: 0,
        }
    }
}

impl Chunks {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn source(
        &mut self,
        bytes: &Arc<Vec<u8>>,
        offset: usize,
        size: usize,
    ) -> Option<u64> {
        let buffer = self.sources.get(&Source::new(bytes, offset, size))?.buffer;
        self.touch(buffer);
        self.hits += 1;
        Some(buffer)
    }

    pub(super) fn remember(
        &mut self,
        buffer: u64,
        bytes: &Arc<Vec<u8>>,
        offset: usize,
        size: usize,
    ) {
        let source = Source::new(bytes, offset, size);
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

    pub(super) fn lookup(&mut self, bytes: &[u8]) -> (Key, Option<u64>) {
        // Content keys only select candidates; exact original bytes decide reuse.
        let entries = &self.entries;
        let (key, buffer) = self.content.lookup(bytes, |id| {
            &entries
                .get(&id)
                .expect("immutable chunk candidate retained")
                .bytes
        });
        if let Some(buffer) = buffer {
            self.touch(buffer);
            self.hits += 1;
        }
        (key, buffer)
    }

    pub(super) fn insert(
        &mut self,
        key: Key,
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
            // Every retained source window must still name live cache owners.
            // Callers retain evicted IDs through their actual copy or direct read.
            self.generation = self
                .generation
                .checked_add(1)
                .expect("immutable chunk eviction generation exhausted");
            self.bytes -= entry.bytes.len();
            for source in entry.sources {
                self.sources.remove(&source);
            }
            self.content.remove(entry.content, old);
            // Cache eviction still joins this command's physical retirement.
            transients.push(old);
        }
        self.bytes += bytes.len();
        self.uploads += 1;
        self.uploaded_bytes = self.uploaded_bytes.saturating_add(bytes.len() as u64);
        self.entries.insert(
            buffer,
            Entry {
                content: key.sampled,
                bytes: bytes.to_vec(),
                sources: VecDeque::new(),
                previous: self.newest,
                next: None,
            },
        );
        let entries = &self.entries;
        self.content.insert(key, buffer, bytes, |id| {
            &entries
                .get(&id)
                .expect("immutable chunk candidate retained")
                .bytes
        });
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
