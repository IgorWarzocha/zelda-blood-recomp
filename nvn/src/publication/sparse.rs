//! The original captured value owns its sorted-word proof and storage.
use crate::Error;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

const PROBED_PUBLICATION: u64 = 1 << 63;

#[derive(Clone)]
pub struct SparseData(Arc<Value>);
struct Value {
    len: usize,
    words: Vec<(u16, u32)>,
    trace: AtomicU64,
}
impl SparseData {
    /// Take the original words, sorting them once and rejecting overlapping or
    /// out-of-bounds entries. An empty logical value need not be published.
    pub fn new(len: usize, mut words: Vec<(u16, u32)>) -> Result<Self, Error> {
        if !len.is_multiple_of(4) || len > u32::MAX as usize {
            return Err(Error::Invalid("resident publication bounds"));
        }
        if !words.is_sorted_by_key(|&(at, _)| at) {
            words.sort_unstable_by_key(|&(at, _)| at);
        }
        let mut previous = None;
        for &(offset, _) in &words {
            if !offset.is_multiple_of(4)
                || usize::from(offset) + 4 > len
                || previous == Some(offset)
            {
                return Err(Error::Invalid("resident publication word order"));
            }
            previous = Some(offset);
        }
        Ok(Self(Arc::new(Value {
            len,
            words,
            trace: AtomicU64::new(0),
        })))
    }

    /// Construct from statically validated strictly sorted, disjoint, 4-byte
    /// aligned `(offset, word)` pairs within `len`.
    pub fn new_prevalidated_sorted(len: usize, words: Vec<(u16, u32)>) -> Self {
        debug_assert!(len.is_multiple_of(4) && len <= u32::MAX as usize);
        debug_assert!({
            let mut prev = None;
            words.iter().all(|&(offset, _)| {
                let ok = offset.is_multiple_of(4)
                    && usize::from(offset) + 4 <= len
                    && prev.is_none_or(|p| offset > p);
                prev = Some(offset);
                ok
            })
        });
        Self(Arc::new(Value {
            len,
            words,
            trace: AtomicU64::new(0),
        }))
    }

    /// Diagnostic identity for the exact immutable value, independent of
    /// allocator-address reuse. Call only for sampled capture values.
    pub fn nominate_capture_trace(&self) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let current = self.0.trace.load(Relaxed);
        if current != 0 {
            return current & !PROBED_PUBLICATION;
        }
        let id = NEXT.fetch_add(1, Relaxed);
        assert!(id < PROBED_PUBLICATION);
        self.0
            .trace
            .compare_exchange(0, id, Relaxed, Relaxed)
            .map_or_else(|existing| existing & !PROBED_PUBLICATION, |_| id)
    }

    pub(super) fn trace_publication(&self) -> Option<u64> {
        if !platform::frame_trace::event_enabled("nvn_sparse_bank") {
            return None;
        }
        let id = self.0.trace.load(Relaxed);
        if id == 0 || id & PROBED_PUBLICATION != 0 {
            return None;
        }
        let prior = self.0.trace.fetch_or(PROBED_PUBLICATION, Relaxed);
        (prior & PROBED_PUBLICATION == 0).then_some(id)
    }

    pub fn len(&self) -> usize {
        self.0.len
    }
    pub fn words(&self) -> &[(u16, u32)] {
        &self.0.words
    }
    pub fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn same(&self, other: &Self) -> bool {
        self.same_owner(other) || (self.len() == other.len() && self.words() == other.words())
    }
}
