//! Append-only dense IDs with sealed shared prefixes and a private suffix.
//! Publishing seals only new rows; a later query never copies prior records.
use std::{
    mem::{size_of, size_of_val},
    ops::{Index, IndexMut},
    sync::Arc,
};

struct Chunk<T> {
    first: usize,
    values: Arc<[T]>,
}
impl<T> Clone for Chunk<T> {
    fn clone(&self) -> Self {
        Self {
            first: self.first,
            values: self.values.clone(),
        }
    }
}
pub(in crate::interface::offset::evaluate) struct Rows<T> {
    chunks: Vec<Chunk<T>>,
    suffix: Vec<T>,
    sealed: usize,
}
impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self {
            chunks: Vec::new(),
            suffix: Vec::new(),
            sealed: 0,
        }
    }
}
impl<T: Clone> Clone for Rows<T> {
    fn clone(&self) -> Self {
        Self {
            chunks: self.chunks.clone(),
            suffix: self.suffix.clone(),
            sealed: self.sealed,
        }
    }
}
impl<T> Rows<T> {
    pub fn len(&self) -> usize {
        self.sealed + self.suffix.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn unsealed_len(&self) -> usize {
        self.suffix.len()
    }
    pub fn push(&mut self, value: T) {
        self.suffix.push(value);
    }
    pub fn seal(&mut self) {
        if self.suffix.is_empty() {
            return;
        }
        let values: Arc<[T]> = std::mem::take(&mut self.suffix).into();
        let first = self.sealed;
        self.sealed += values.len();
        self.chunks.push(Chunk { first, values });
    }
    fn chunk(&self, index: usize) -> usize {
        let first = &self.chunks[0];
        if index < first.values.len() {
            return 0;
        }
        let last = self.chunks.len() - 1;
        if index >= self.chunks[last].first {
            return last;
        }
        self.chunks.partition_point(|c| c.first <= index) - 1
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.chunks
            .iter()
            .flat_map(|c| c.values.iter())
            .chain(&self.suffix)
    }
    // Prefix allocation bytes remain charged by the original retained parent.
    // This product owns its small chunk directory and newly sealed suffix only.
    pub fn own_bytes(&self, prefix: usize) -> usize {
        self.chunks.capacity() * size_of::<Chunk<T>>()
            + self.suffix.capacity() * size_of::<T>()
            + self
                .chunks
                .iter()
                .filter(|c| c.first >= prefix)
                .map(|c| 2 * size_of::<usize>() + size_of_val(c.values.as_ref()))
                .sum::<usize>()
    }
}
impl<T: Ord> Rows<T> {
    pub fn binary_search(&self, value: &T) -> Result<usize, usize> {
        let (mut lo, mut hi) = (0, self.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self[mid].cmp(value) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Equal => return Ok(mid),
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        Err(lo)
    }
}
impl<T: Clone> Rows<T> {
    // Only the unseen-expression fallback materialises old dependency records.
    // Ordinary reached-source continuation writes remain in the private suffix.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.chunks
            .iter_mut()
            .flat_map(|c| Arc::make_mut(&mut c.values).iter_mut())
            .chain(self.suffix.iter_mut())
    }
}
impl<T> Index<usize> for Rows<T> {
    type Output = T;
    fn index(&self, index: usize) -> &T {
        if index >= self.sealed {
            return &self.suffix[index - self.sealed];
        }
        let chunk = &self.chunks[self.chunk(index)];
        &chunk.values[index - chunk.first]
    }
}
impl<T: Clone> IndexMut<usize> for Rows<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        if index >= self.sealed {
            return &mut self.suffix[index - self.sealed];
        }
        let at = self.chunk(index);
        let chunk = &mut self.chunks[at];
        &mut Arc::make_mut(&mut chunk.values)[index - chunk.first]
    }
}
