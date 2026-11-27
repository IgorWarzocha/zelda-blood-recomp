//! The original captured value owns its sorted-word proof and storage.
use crate::Error;
use std::sync::Arc;

#[derive(Clone)]
pub struct SparseData(Arc<Value>);
struct Value {
    len: usize,
    words: Vec<(u16, u32)>,
}
impl SparseData {
    /// Take the original words, sorting them once and rejecting overlapping or
    /// out-of-bounds entries. An empty logical value need not be published.
    pub fn new(len: usize, mut words: Vec<(u16, u32)>) -> Result<Self, Error> {
        if !len.is_multiple_of(4) || len > u32::MAX as usize {
            return Err(Error::Invalid("resident publication bounds"));
        }
        words.sort_unstable_by_key(|&(at, _)| at);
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
        // The existing slot charge reserves four native-byte sizes for this
        // original pair storage. Ordinary geometric Vec growth already fits.
        if words.capacity() > len / 2 {
            words = words.into_boxed_slice().into_vec();
        }
        Ok(Self(Arc::new(Value { len, words })))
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
