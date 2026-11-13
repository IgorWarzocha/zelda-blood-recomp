//! Exact immutable input identity proves a redundant CPU copy, never ownership.
use super::Error;
use std::ops::{Deref, Range};
use std::sync::{Arc, Weak};

struct AppliedSeed {
    source: Weak<Vec<u8>>,
    source_offset: usize,
    destination: Range<usize>,
}

pub(super) struct GpuBaseline {
    bytes: Vec<u8>,
    seed: Option<AppliedSeed>,
}

impl From<Vec<u8>> for GpuBaseline {
    fn from(bytes: Vec<u8>) -> Self {
        Self { bytes, seed: None }
    }
}

// Reads remain ordinary slices. There is deliberately no DerefMut: every
// baseline mutation must invalidate the literal-copy witness through write().
impl Deref for GpuBaseline {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl GpuBaseline {
    pub(super) fn capacity(&self) -> usize {
        self.bytes.capacity()
    }

    pub(super) fn write(&mut self, range: Range<usize>, bytes: &[u8]) -> Result<(), Error> {
        let destination = self.bytes.get_mut(range).ok_or(Error::Argument)?;
        if destination.len() != bytes.len() {
            return Err(Error::Argument);
        }
        self.seed = None;
        destination.copy_from_slice(bytes);
        Ok(())
    }

    pub(super) fn copy_seed(
        &mut self,
        at: usize,
        source: &Arc<Vec<u8>>,
        source_offset: usize,
        size: usize,
    ) -> Result<bool, Error> {
        let end = at.checked_add(size).ok_or(Error::Argument)?;
        let source_end = source_offset.checked_add(size).ok_or(Error::Argument)?;
        let bytes = source
            .get(source_offset..source_end)
            .ok_or(Error::Argument)?;
        let range = at..end;
        if self.seed.as_ref().is_some_and(|seed| {
            seed.destination == range
                && seed.source_offset == source_offset
                && seed
                    .source
                    .upgrade()
                    .is_some_and(|old| Arc::ptr_eq(&old, source))
        }) {
            return Ok(true);
        }
        self.write(range.clone(), bytes)?;
        self.seed = Some(AppliedSeed {
            source: Arc::downgrade(source),
            source_offset,
            destination: range,
        });
        Ok(false)
    }
}
