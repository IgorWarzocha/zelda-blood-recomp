//! A boot owner lends positively qualified compute sources to ordinary flights.
use super::*;
use std::collections::HashSet;

const MAX_BYTES: usize = 256 * 1024 * 1024;
const MAX_SOURCES: usize = 512;
const MAX_RUNNING: usize = 2;

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct KnownComputeSources {
    owner: Option<u64>,
    // Cold consume filter: unrelated executable requests never take the pool
    // lock. Only the pool's live Arc and owner id authorize a release.
    unobserved: HashSet<usize>,
}

struct Entry {
    owner: u64,
    source: Arc<Source>,
    bytes: usize,
    background_ready: bool,
}

#[derive(Default)]
pub(super) struct Known {
    entries: HashMap<usize, Entry>,
    pending: VecDeque<usize>,
    bytes: usize,
    running: usize,
}

fn key(source: &Source) -> usize {
    std::ptr::from_ref(source).addr()
}

fn hex(identity: [u8; 32]) -> String {
    identity
        .into_iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Known {
    fn admit(&mut self, owner: u64, source: Arc<Source>, pending: bool) -> bool {
        let id = key(&source);
        let bytes =
            source.control().len() + source.code().len() + std::mem::size_of::<Source>() + 112;
        if self.entries.len() >= MAX_SOURCES
            || bytes > MAX_BYTES - self.bytes
            || self.entries.contains_key(&id)
        {
            return false;
        }
        self.entries.insert(
            id,
            Entry {
                owner,
                source,
                bytes,
                background_ready: false,
            },
        );
        if pending {
            self.pending.push_back(id);
        }
        self.bytes += bytes;
        true
    }

    pub(super) fn contains(&self, source: &Source) -> bool {
        self.entries.contains_key(&key(source))
    }

    pub(super) fn promote(&mut self, source: &Source) {
        let id = key(source);
        if self.entries.contains_key(&id)
            && let Some(index) = self.pending.iter().position(|pending| *pending == id)
        {
            self.pending.remove(index);
        }
    }

    pub(super) fn next(&mut self) -> Option<Arc<Source>> {
        if self.running >= MAX_RUNNING {
            return None;
        }
        let id = self.pending.pop_front()?;
        self.running += 1;
        Some(self.entries[&id].source.clone())
    }

    /// Charge the actual graph to the same owner, or drop its optional hold.
    /// If live observation/owner retirement won the race there is no hold to
    /// recover, and the flight's result already belongs to that live Source.
    pub(super) fn finish(&mut self, source: &Source, optional: bool) {
        if optional {
            self.running -= 1;
        }
        let id = key(source);
        if let Some(entry) = self.entries.get_mut(&id) {
            let decoded = source
                .decoded
                .get()
                .and_then(|result| result.as_ref().ok())
                .map(ampere_spirv::DecodedSource::retained_bytes);
            if let Some(bytes) = decoded.filter(|bytes| *bytes <= MAX_BYTES - self.bytes) {
                entry.background_ready = optional;
                entry.bytes += bytes;
                self.bytes += bytes;
            } else {
                self.release(id);
            }
        }
    }

    fn release(&mut self, id: usize) -> Option<Entry> {
        let entry = self.entries.remove(&id)?;
        self.bytes -= entry.bytes;
        Some(entry)
    }
}

impl KnownComputeSources {
    /// The caller supplies distinct authenticated compute owners with checked
    /// executable products. Nomination never joins a source worker.
    pub fn enqueue(&mut self, sources: impl Iterator<Item = Arc<Source>>) {
        let mut sources = sources.peekable();
        if sources.peek().is_none() {
            return;
        }
        let pool = pool();
        if pool.workers.load(Ordering::Acquire) == 0 {
            return;
        }
        let owner = *self
            .owner
            .get_or_insert_with(|| NEXT_OWNER.fetch_add(1, Ordering::Relaxed));
        let (admitted, declined, bytes) = {
            let mut queue = pool.queue.lock().unwrap();
            let mut admitted = 0;
            let mut declined = 0;
            for source in sources {
                if queue.flights.failed(&source) {
                    declined += 1;
                    continue;
                }
                let id = key(&source);
                // An existing exact flight will do the accounting.
                let pending = !queue.flights.active(id);
                if queue.known.admit(owner, source, pending) {
                    self.unobserved.insert(id);
                    admitted += 1;
                } else {
                    declined += 1;
                }
            }
            (admitted, declined, queue.known.bytes)
        };
        pool.wake.notify_all();
        eprintln!(
            "native.startup compute_source_proofs queued={admitted} declined={declined} input_bytes={bytes}; background exact source lane"
        );
    }

    pub fn observe(&mut self, source: &Source) {
        let id = key(source);
        if !self.unobserved.remove(&id) {
            return;
        }
        let owner = self.owner.unwrap();
        let pool = POOL.get().unwrap();
        let (entry, remaining) = {
            let mut queue = pool.queue.lock().unwrap();
            if !queue
                .known
                .entries
                .get(&id)
                .is_some_and(|entry| entry.owner == owner)
            {
                return;
            }
            queue.known.promote(source);
            (queue.known.release(id).unwrap(), queue.known.bytes)
        };
        let ready = if entry.background_ready {
            "background"
        } else {
            "live"
        };
        eprintln!(
            "native.startup compute_source_consumed source={} bytes={} remaining_bytes={remaining} proof={ready}; same live Source owner",
            hex(source.identity()),
            entry.bytes,
        );
    }
}

impl Drop for KnownComputeSources {
    fn drop(&mut self) {
        let Some(owner) = self.owner else { return };
        let pool = POOL.get().unwrap();
        let mut queue = pool.queue.lock().unwrap();
        let retired: Vec<_> = queue
            .known
            .entries
            .iter()
            .filter_map(|(&id, entry)| (entry.owner == owner).then_some(id))
            .collect();
        let released: Vec<_> = retired
            .into_iter()
            .filter_map(|id| queue.known.release(id))
            .collect();
        let Known {
            entries, pending, ..
        } = &mut queue.known;
        pending.retain(|id| entries.contains_key(id));
        drop(queue);
        // Active flights still own the exact Source and wake any live joiner.
        drop(released);
    }
}
