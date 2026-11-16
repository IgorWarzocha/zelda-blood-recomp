//! Mutable comparison bytes retain weak immutable value identity, never authority.
use super::{Comparison, Error};
use std::ops::{Deref, Range};
use std::sync::{Arc, Weak};

struct Identity {
    source: Weak<Vec<u8>>,
    source_offset: usize,
    destination: Range<usize>,
}

pub(super) struct Bytes {
    bytes: Arc<Vec<u8>>,
    identity: Option<Identity>,
    // Local to this value owner; exhaustion disables equality reuse forever.
    revision: u64,
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes: Arc::new(bytes),
            identity: None,
            revision: 0,
        }
    }
}

// Reads remain ordinary slices. There is deliberately no DerefMut: every
// baseline mutation must invalidate value identity through write()/merge_gpu().
impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Bytes {
    /// Independent comparison owners may share their initial equal value.
    /// Every mutation still detaches through Arc::make_mut and clears identity.
    pub(super) fn equal_pair(bytes: Vec<u8>) -> (Self, Self) {
        let size = bytes.len();
        let first = Self::from(bytes);
        let second = Self {
            bytes: Arc::clone(&first.bytes),
            identity: None,
            revision: 0,
        };
        observed_initial_pair(size);
        (first, second)
    }

    pub(super) fn revision(&self) -> Option<u64> {
        (self.revision != u64::MAX).then_some(self.revision)
    }

    fn changed(&mut self) {
        self.identity = None;
        self.revision = self.revision.checked_add(1).unwrap_or(u64::MAX);
    }

    pub(super) fn capacity(&self) -> usize {
        self.bytes.capacity()
    }

    pub(super) fn write(&mut self, range: Range<usize>, bytes: &[u8]) -> Result<(), Error> {
        let destination = self.bytes.get(range.clone()).ok_or(Error::Argument)?;
        if destination.len() != bytes.len() {
            return Err(Error::Argument);
        }
        self.changed();
        Arc::make_mut(&mut self.bytes)[range].copy_from_slice(bytes);
        Ok(())
    }

    pub(super) fn merge_gpu(
        &mut self,
        range: Range<usize>,
        previous: &[u8],
        next: &[u8],
    ) -> Result<(), Error> {
        self.bytes.get(range.clone()).ok_or(Error::Argument)?;
        self.changed();
        crate::native::virtual_pool::merge_gpu_bytes(
            &mut Arc::make_mut(&mut self.bytes)[range],
            previous,
            next,
        )
    }

    // This is literal value identity, not a current-source or ownership proof.
    // Weak references retain no historical image for a small page fragment.
    pub(super) fn shared(&self, range: &Range<usize>) -> Option<(Arc<Vec<u8>>, usize)> {
        let seed = self.identity.as_ref()?;
        if range.start < seed.destination.start || range.end > seed.destination.end {
            return None;
        }
        Some((
            seed.source.upgrade()?,
            seed.source_offset + range.start - seed.destination.start,
        ))
    }

    pub(super) fn snapshot(&self, range: &Range<usize>) -> (Arc<Vec<u8>>, usize) {
        self.shared(range)
            .unwrap_or_else(|| (self.bytes.clone(), range.start))
    }

    fn remember(&mut self, range: Range<usize>, source: &Arc<Vec<u8>>, source_offset: usize) {
        debug_assert!(range.end <= self.bytes.len());
        debug_assert!(source_offset + range.len() <= source.len());
        if self
            .shared(&range)
            .is_some_and(|(old, offset)| Arc::ptr_eq(&old, source) && offset == source_offset)
        {
            return;
        }
        self.identity = Some(Identity {
            source: Arc::downgrade(source),
            source_offset,
            destination: range,
        });
    }

    pub(super) fn copy_seed(
        &mut self,
        at: usize,
        source: &Comparison,
        source_offset: usize,
        size: usize,
    ) -> Result<bool, Error> {
        let end = source_offset.checked_add(size).ok_or(Error::Argument)?;
        let mut reused = true;
        source.visit(source_offset..end, |relative, bytes, offset, len| {
            reused &= self.copy_shared(at + relative, bytes, offset, len)?;
            Ok(())
        })?;
        Ok(reused)
    }

    fn copy_shared(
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
        if Arc::ptr_eq(&self.bytes, source) && at == source_offset
            || self
                .shared(&range)
                .is_some_and(|(old, offset)| Arc::ptr_eq(&old, source) && offset == source_offset)
        {
            return Ok(true);
        }
        self.write(range.clone(), bytes)?;
        self.remember(range, source, source_offset);
        Ok(false)
    }
}

fn observed_initial_pair(bytes: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static PAGES: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    BYTES.fetch_add(bytes as u64, Relaxed);
    let pages = PAGES.fetch_add(1, Relaxed) + 1;
    if pages.is_power_of_two() {
        eprintln!(
            "nvn: shared initial baselines pages={pages} initial_bytes={}; one initial value copy, independent copy-on-write comparisons; later mutations may allocate a second copy",
            BYTES.load(Relaxed),
        );
    }
}
