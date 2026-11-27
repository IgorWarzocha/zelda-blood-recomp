//! Process-local reuse of immutable source decoding and resource analysis.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem::size_of,
    sync::{Arc, LazyLock, Mutex, OnceLock, Weak},
};

use crate::{Error, analysis, decode, interface::Analysis, program, sha256};
mod owner;
pub use owner::DecodedSource;

const MAX_RECENT_SOURCES: usize = 256;
const MAX_RECENT_BYTES: usize = 256 * 1024 * 1024;
type Key = ([u8; 32], [u8; 32]);
type Result = std::result::Result<Arc<Prepared>, Error>;

pub(crate) struct Prepared {
    pub guest: program::Guest,
    pub instructions: Vec<decode::Inst>,
    pub analysis: Arc<Analysis>,
    pub dispatch: crate::blocks::Plan,
    pub flow: crate::emit::SourceFlow,
    pub shared_barriers: (crate::blocks::BarrierSites, crate::blocks::BarrierSites),
    retained_bytes: usize,
}

impl Prepared {
    fn decode(control: &[u8], code: &[u8]) -> std::result::Result<Self, Error> {
        let guest = program::decode(control, code)?;
        let instructions = decode::decode(&guest.words)?;
        let calls = crate::blocks::calls(&guest.words, &instructions);
        let constant_targets = calls
            .is_none()
            .then(|| crate::blocks::ConstantTargets::prove(&guest, code, &instructions))
            .flatten();
        let mut flow = crate::emit::SourceFlow::new(
            &guest,
            &instructions,
            calls.as_ref(),
            constant_targets.as_ref(),
        );
        let dispatch = crate::blocks::plan(
            &guest.words,
            &instructions,
            calls.as_ref(),
            constant_targets,
            flow.block_boundaries(),
        );
        let shared_barriers = crate::blocks::barriers(&guest.words, &dispatch, calls.as_ref());
        flow.constrain_shared_barriers(&shared_barriers);
        let mut analysis =
            analysis::analyze_program(&guest, &instructions, &dispatch, calls.as_ref());
        analysis.qualified_constant_bytes = flow.qualified_constant_bytes();
        let analysis = Arc::new(analysis);
        let mut prepared = Self {
            guest,
            instructions,
            analysis,
            dispatch,
            flow,
            shared_barriers,
            retained_bytes: 0,
        };
        prepared.retained_bytes = prepared.retained_bytes();
        Ok(prepared)
    }

    fn retained_bytes(&self) -> usize {
        let mut bytes = size_of::<Self>() + size_of::<Analysis>() + 4 * size_of::<usize>();
        bytes = bytes.saturating_add(vector_bytes(&self.guest.words));
        bytes = bytes.saturating_add(vector_bytes(&self.instructions));
        bytes = bytes.saturating_add(vector_bytes(&self.dispatch.steps));
        bytes = bytes.saturating_add(self.dispatch.chains.retained_bytes());
        bytes = bytes.saturating_add(
            self.dispatch
                .constant_targets
                .as_ref()
                .map_or(0, crate::blocks::ConstantTargets::retained_bytes),
        );
        bytes = bytes.saturating_add(self.flow.retained_bytes());
        bytes = bytes.saturating_add(self.shared_barriers.0.retained_bytes());
        bytes = bytes.saturating_add(self.shared_barriers.1.retained_bytes());
        bytes = bytes.saturating_add(vector_bytes(&self.analysis.constants));
        bytes = bytes.saturating_add(vector_bytes(&self.analysis.native_constants));
        bytes = bytes
            .saturating_add(self.analysis.operand_layout.retained_bytes() + 2 * size_of::<usize>());
        for ranges in self.analysis.constant_read_ranges.iter().flatten() {
            bytes = bytes
                .saturating_add(std::mem::size_of_val(ranges.as_ref()) + 2 * size_of::<usize>());
        }
        bytes = bytes.saturating_add(vector_bytes(&self.analysis.images));
        bytes = bytes.saturating_add(vector_bytes(&self.analysis.image_handle_sources));
        bytes = bytes.saturating_add(vector_bytes(&self.analysis.global_roots));
        bytes = bytes.saturating_add(vector_bytes(&self.analysis.indexed_global_roots));
        let mut nodes = HashSet::new();
        let mut terms = HashSet::new();
        for extent in self
            .analysis
            .global_roots
            .iter()
            .map(|root| &root.extent)
            .chain(
                self.analysis
                    .indexed_global_roots
                    .iter()
                    .map(|root| &root.extent),
            )
            .chain(
                self.analysis
                    .image_handle_sources
                    .iter()
                    .filter_map(|source| {
                        if let crate::interface::ImageHandleValue::Loaded(root) = &source.value {
                            Some(&root.extent)
                        } else {
                            None
                        }
                    }),
            )
        {
            if let Some(displacement) = &extent.displacement {
                bytes = bytes.saturating_add(displacement.terms.retained_bytes(&mut terms));
                for term in displacement.terms.iter() {
                    bytes = bytes.saturating_add(term.retained_bytes(&mut nodes));
                }
            }
        }
        for source in &self.analysis.image_handle_sources {
            if let crate::interface::ImageHandleValue::Scalar(value) = &source.value {
                bytes = bytes.saturating_add(value.retained_bytes(&mut nodes));
            }
        }
        bytes
    }
}

fn vector_bytes<T>(items: &Vec<T>) -> usize {
    items.capacity().saturating_mul(size_of::<T>())
}

#[derive(Default)]
struct Entry {
    prepared: OnceLock<Result>,
}

impl Entry {
    fn retained_bytes(&self) -> usize {
        (size_of::<Self>() + 2 * size_of::<usize>()).saturating_add(
            self.prepared
                .get()
                .and_then(|result| result.as_ref().ok())
                .map_or(0, |prepared| prepared.retained_bytes),
        )
    }
}

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Weak<Entry>>,
    recent: VecDeque<Arc<Entry>>,
    retained_bytes: usize,
    peak_bytes: usize,
    capacity_evictions: u64,
    byte_evictions: u64,
    oversized: u64,
    decodes: u64,
    joins: u64,
    ready_hits: u64,
    next_weak_prune: usize,
}

impl Cache {
    fn entry(&mut self, key: Key) -> Arc<Entry> {
        if let Some(entry) = self.entries.get(&key).and_then(Weak::upgrade) {
            return entry;
        }
        // The weak index must not grow with every source visited in an archive.
        // Running callers keep their entry alive even when it is not retained.
        if self.entries.len() >= self.next_weak_prune {
            self.entries.retain(|_, entry| entry.strong_count() != 0);
            // Live Source owners can outnumber the recent cache. Do not
            // rescan them at every new decode once that happens.
            self.next_weak_prune = self.entries.len() + MAX_RECENT_SOURCES * 2;
        }
        let entry = Arc::new(Entry::default());
        self.entries.insert(key, Arc::downgrade(&entry));
        entry
    }

    fn remember(&mut self, entry: &Arc<Entry>) -> Vec<Arc<Entry>> {
        if let Some(index) = self.recent.iter().position(|old| Arc::ptr_eq(old, entry)) {
            let old = self.recent.remove(index).unwrap();
            self.recent.push_back(old);
            return Vec::new();
        }
        let mut retired = Vec::new();
        let bytes = entry.retained_bytes();
        if bytes <= MAX_RECENT_BYTES {
            self.retained_bytes += bytes;
            self.recent.push_back(Arc::clone(entry));
        } else {
            self.oversized += 1;
        }
        while self.recent.len() > MAX_RECENT_SOURCES || self.retained_bytes > MAX_RECENT_BYTES {
            if self.retained_bytes > MAX_RECENT_BYTES {
                self.byte_evictions += 1;
            } else {
                self.capacity_evictions += 1;
            }
            let old = self.recent.pop_front().unwrap();
            self.retained_bytes -= old.retained_bytes();
            retired.push(old);
        }
        self.peak_bytes = self.peak_bytes.max(self.retained_bytes);
        retired
    }
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| Mutex::new(Cache::default()));

pub(crate) fn prepare(control: &[u8], code: &[u8]) -> Result {
    acquire(control, code)?.prepared.get().unwrap().clone()
}

fn acquire(control: &[u8], code: &[u8]) -> std::result::Result<Arc<Entry>, Error> {
    // Hash the two complete immutable inputs separately, preserving their
    // boundaries without retaining the source archive or a caller's owner.
    let key = (sha256(control), sha256(code));
    let entry = CACHE.lock().unwrap().entry(key);
    // Only callers for the same source wait here. Decoding, scalar/CFG work,
    // memory accounting and later emission never hold the process-wide lock.
    let ready = entry.prepared.get().is_some();
    let mut decoded = false;
    let result = entry
        .prepared
        .get_or_init(|| {
            decoded = true;
            Prepared::decode(control, code).map(Arc::new)
        })
        .as_ref()
        .map(|_| ())
        .map_err(|error| *error);
    let retired = {
        let mut cache = CACHE.lock().unwrap();
        cache.decodes += u64::from(decoded);
        cache.ready_hits += u64::from(ready);
        cache.joins += u64::from(!decoded && !ready);
        cache.remember(&entry)
    };
    // Releasing a large scalar DAG can be expensive too.
    drop(retired);
    result?;
    Ok(entry)
}
