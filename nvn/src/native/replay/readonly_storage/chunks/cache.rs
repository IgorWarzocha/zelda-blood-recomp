//! Indexed immutable content ownership with constant-time source hits and LRU.
use super::{
    CHUNK, Error,
    content::{Content, Key},
    source::{Allocation, Bytes, Identity},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

// Forest packets revisit several hundred MiB of immutable sources, including
// many page-sized buffers. Do not let their slot count evict the large stable
// transfer windows while the actual byte budget still has room.
const BASE_BYTES: usize = 512 * CHUNK;
const MAX_BYTES: usize = 768 * CHUNK;
pub(super) const ENTRIES: usize = 32768;
const SOURCES: usize = 64;
// Slice Weak owners retain their inline payloads. Keep one recent bank owner
// per native stage, not the much larger capture-allocation history.
const HOST_SOURCES: usize = 8;

struct Witness {
    // Retaining the allocation prevents pointer reuse after its last strong
    // owner is released. Capture payloads remain independently reclaimable.
    _allocation: Allocation,
    buffer: u64,
}

struct DirectWindow {
    source: Identity,
    witness: Witness,
}

struct Entry {
    content: u64,
    original: Original,
    direct: Option<u64>,
    sources: VecDeque<Identity>,
    host_sources: VecDeque<Identity>,
    previous: Option<u64>,
    next: Option<u64>,
}

pub(super) enum Original {
    Mapped(usize),
    Owned(Arc<[u8]>),
}

impl Original {
    fn len(&self) -> usize {
        match self {
            Self::Mapped(len) => *len,
            Self::Owned(bytes) => bytes.len(),
        }
    }

    fn bytes<'a>(&'a self, gpu: &'a vk::GameRenderer, id: u64) -> Result<&'a [u8], Error> {
        match self {
            Self::Mapped(_) => gpu.cached_copy_source_bytes(id).map_err(Error::Renderer),
            Self::Owned(bytes) => Ok(bytes),
        }
    }
}

pub(in crate::native::replay::readonly_storage) struct Chunks {
    entries: HashMap<u64, Entry>,
    content: Content,
    sources: HashMap<Identity, Witness>,
    oldest: Option<u64>,
    newest: Option<u64>,
    pub(super) bytes: usize,
    pub(super) budget: usize,
    pub(super) hits: u64,
    pub(super) uploads: u64,
    pub(super) byte_evictions: u64,
    pub(super) slot_evictions: u64,
    pub(super) window: super::window::Window,
    pub(super) generation: u64,
    pub(super) window_hits: u64,
    pub(super) window_chunks: u64,
    pub(super) mapped_upload_bytes: u64,
    pub(super) narrow_uploads: u64,
    pub(super) narrow_upload_bytes: u64,
    pub(super) direct_upload_bytes: u64,
    pub(super) host_bindings: u64,
    pub(super) host_reuses: u64,
    pub(super) host_reused_bytes: u64,
    direct_window: Option<DirectWindow>,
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
            byte_evictions: 0,
            slot_evictions: 0,
            window: Default::default(),
            generation: 0,
            window_hits: 0,
            window_chunks: 0,
            mapped_upload_bytes: 0,
            narrow_uploads: 0,
            narrow_upload_bytes: 0,
            direct_upload_bytes: 0,
            host_bindings: 0,
            host_reuses: 0,
            host_reused_bytes: 0,
            direct_window: None,
        }
    }
}

impl Chunks {
    pub(super) fn reserve_window(&mut self, bytes: usize) {
        self.budget = self.budget.max(bytes.min(MAX_BYTES));
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn source(&mut self, source: Identity) -> Option<u64> {
        let buffer = self.sources.get(&source)?.buffer;
        self.touch(buffer);
        self.hits += 1;
        Some(buffer)
    }

    pub(super) fn remember(&mut self, buffer: u64, bytes: Bytes<'_>, source: Identity) {
        let entry = self
            .entries
            .get_mut(&buffer)
            .expect("immutable chunk owner retained");
        let (sources, limit) = if bytes.host() {
            (&mut entry.host_sources, HOST_SOURCES)
        } else {
            (&mut entry.sources, SOURCES)
        };
        if sources.len() == limit {
            if let Some(old) = sources.pop_front() {
                self.sources.remove(&old);
            }
        }
        sources.push_back(source);
        self.sources.insert(
            source,
            Witness {
                _allocation: bytes.allocation(),
                buffer,
            },
        );
    }

    pub(super) fn lookup(
        &mut self,
        gpu: &vk::GameRenderer,
        bytes: &[u8],
    ) -> Result<(Key, Option<u64>), Error> {
        // Content keys only select candidates; exact original bytes decide reuse.
        let entries = &self.entries;
        let (key, buffer) = self.content.lookup(bytes, |id| {
            entries
                .get(&id)
                .expect("immutable chunk candidate retained")
                .original
                .bytes(gpu, id)
        })?;
        if let Some(buffer) = buffer {
            self.touch(buffer);
            self.hits += 1;
        }
        Ok((key, buffer))
    }

    pub(super) fn insert(
        &mut self,
        gpu: &vk::GameRenderer,
        key: Key,
        original: Original,
        buffer: u64,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        let bytes = original.bytes(gpu, buffer)?;
        while self.bytes + bytes.len() > self.budget || self.entries.len() >= ENTRIES {
            let Some(old) = self.oldest else { break };
            if self.bytes + bytes.len() > self.budget {
                self.byte_evictions += 1;
            } else {
                self.slot_evictions += 1;
            }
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
            self.direct_window = None;
            self.bytes -= entry.original.len();
            for source in entry.sources.into_iter().chain(entry.host_sources) {
                self.sources.remove(&source);
            }
            self.content.remove(entry.content, old);
            // Cache eviction still joins this command's physical retirement.
            transients.push(old);
            if let Some(direct) = entry.direct {
                transients.push(direct);
            }
        }
        let entries = &self.entries;
        self.content.insert(key, buffer, bytes, |id| {
            entries
                .get(&id)
                .expect("immutable chunk candidate retained")
                .original
                .bytes(gpu, id)
        })?;
        if matches!(original, Original::Mapped(_)) {
            self.mapped_upload_bytes += bytes.len() as u64;
        }
        self.bytes += bytes.len();
        self.uploads += 1;
        self.entries.insert(
            buffer,
            Entry {
                content: key.sampled,
                original,
                direct: None,
                sources: VecDeque::new(),
                host_sources: VecDeque::new(),
                previous: self.newest,
                next: None,
            },
        );
        self.append(buffer);
        Ok(())
    }

    pub(super) fn direct(&self, primary: u64) -> Option<u64> {
        let entry = &self.entries[&primary];
        match &entry.original {
            Original::Owned(_) => Some(primary),
            Original::Mapped(_) => entry.direct,
        }
    }

    pub(super) fn last_direct(&mut self, source: Identity) -> Option<u64> {
        let direct = self.direct_window.as_ref()?;
        if direct.source != source {
            return None;
        }
        self.hits += 1;
        self.window_hits += 1;
        self.window_chunks += 1;
        Some(direct.witness.buffer)
    }

    pub(super) fn remember_direct_window(
        &mut self,
        capture: Bytes<'_>,
        source: Identity,
        buffer: u64,
    ) {
        self.direct_window = Some(DirectWindow {
            source,
            witness: Witness {
                _allocation: capture.allocation(),
                buffer,
            },
        });
    }

    pub(super) fn host_binding(&mut self, capture: Bytes<'_>, bytes: usize, uploaded: bool) {
        if capture.host() {
            self.host_bindings += 1;
            if !uploaded {
                self.host_reuses += 1;
                self.host_reused_bytes += bytes as u64;
            }
        }
    }

    pub(super) fn remember_direct(&mut self, primary: u64, direct: u64) {
        let entry = self
            .entries
            .get_mut(&primary)
            .expect("primary chunk retained");
        debug_assert!(entry.direct.is_none() && matches!(entry.original, Original::Mapped(_)));
        self.direct_upload_bytes += entry.original.len() as u64;
        entry.direct = Some(direct);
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
