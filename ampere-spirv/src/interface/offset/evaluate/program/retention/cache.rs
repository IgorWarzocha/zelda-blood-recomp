//! Recent terminal paths keep their original prefixes. Index storage is
//! charged once to this source, rather than again for every continuation.
use super::*;
use std::collections::VecDeque;

struct IndexCharge {
    bytes: usize,
    source: Arc<AtomicUsize>,
}
impl Drop for IndexCharge {
    fn drop(&mut self) {
        LIVE_START_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
        LIVE_INDEX_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
        self.source.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}
pub(super) struct Continuation {
    pub product: Arc<Retained>,
}
#[derive(Default)]
pub(super) struct Cache {
    pub starts: VecDeque<(usize, Arc<Retained>)>,
    pub continuations: VecDeque<Continuation>,
    pub next_id: u64,
    index: Option<IndexCharge>,
}
impl Cache {
    pub fn ensure_index(&mut self, source: &Arc<AtomicUsize>) -> bool {
        if self.index.is_some() {
            return true;
        }
        let starts = VecDeque::with_capacity(PER_SOURCE_STARTS);
        let continuations = VecDeque::with_capacity(PER_SOURCE_CONTINUATIONS);
        let bytes = starts.capacity() * std::mem::size_of::<(usize, Arc<Retained>)>()
            + continuations.capacity() * std::mem::size_of::<Continuation>();
        if source.load(Ordering::Relaxed).saturating_add(bytes) > PER_SOURCE_BYTES
            || LIVE_START_BYTES
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                    current
                        .checked_add(bytes)
                        .filter(|&next| next <= START_BYTES)
                })
                .is_err()
        {
            return false;
        }
        source.fetch_add(bytes, Ordering::Relaxed);
        LIVE_INDEX_BYTES.fetch_add(bytes, Ordering::Relaxed);
        self.starts = starts;
        self.continuations = continuations;
        self.index = Some(IndexCharge {
            bytes,
            source: source.clone(),
        });
        true
    }
    pub fn get(&mut self, prefix: u64, root: usize) -> Option<Arc<Retained>> {
        self.find(prefix, |product| product.source_root == root)
    }
    pub fn get_expression(&mut self, prefix: u64, identity: usize) -> Option<Arc<Retained>> {
        self.find(prefix, |product| product.expression() == identity)
    }
    fn find(&mut self, prefix: u64, matches: impl Fn(&Retained) -> bool) -> Option<Arc<Retained>> {
        if prefix == 0 {
            let at = self
                .starts
                .iter()
                .position(|(_, product)| matches(product))?;
            let entry = self.starts.remove(at).unwrap();
            let value = entry.1.clone();
            self.starts.push_front(entry);
            return Some(value);
        }
        for at in 0..self.continuations.len() {
            let mut product = &self.continuations[at].product;
            while let Some(parent) = product.parent() {
                if parent.id == prefix && matches(product) {
                    let value = product.clone();
                    let ancestor = value.id != self.continuations[at].product.id;
                    let entry = self.continuations.remove(at).unwrap();
                    self.continuations.push_front(entry);
                    if ancestor {
                        ANCESTOR_HITS.fetch_add(1, Ordering::Relaxed);
                    }
                    return Some(value);
                }
                if parent.id < prefix {
                    break;
                }
                product = parent;
            }
        }
        None
    }
    pub fn drop_continuation(&mut self) -> bool {
        if self.continuations.pop_back().is_none() {
            return false;
        }
        EXT_EVICTIONS.fetch_add(1, Ordering::Relaxed);
        true
    }
    pub fn make_room(&mut self, prefix: u64, bytes: usize, source: &AtomicUsize) -> bool {
        if prefix == 0 {
            while self.starts.len() >= PER_SOURCE_STARTS {
                self.starts.pop_back();
                START_EVICTIONS.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            while self.continuations.len() >= PER_SOURCE_CONTINUATIONS {
                self.drop_continuation();
            }
        }
        while source.load(Ordering::Relaxed).saturating_add(bytes) > PER_SOURCE_BYTES {
            if self.drop_continuation() {
                continue;
            }
            if prefix != 0 || self.starts.pop_back().is_none() {
                return false;
            }
            START_EVICTIONS.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
    pub fn completed(&mut self, product: &Arc<Retained>) {
        if !product.continuation {
            return;
        }
        if let Some(at) = self
            .continuations
            .iter()
            .position(|entry| entry.product.id == product.id)
        {
            let entry = self.continuations.remove(at).unwrap();
            self.continuations.push_front(entry);
            return;
        }
        // An admitted evaluator can finish after its optional entry was evicted.
        // Its owned prefix is already charged; lend it back without new storage.
        while self.continuations.len() >= PER_SOURCE_CONTINUATIONS {
            self.drop_continuation();
        }
        self.continuations.push_front(Continuation {
            product: product.clone(),
        });
    }
}
