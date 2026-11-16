//! Mutable comparison bytes retain weak immutable value identity, never authority.
use super::Error;
use crate::native::virtual_pool::CanonicalWitness;
use std::cell::RefCell;
use std::ops::{Deref, Range};
use std::sync::{Arc, Weak};

struct Identity {
    source: Weak<Vec<u8>>,
    source_offset: usize,
    destination: Range<usize>,
}

struct CanonicalIdentity {
    witness: CanonicalWitness,
    source_offset: usize,
    destination: Range<usize>,
}

pub(super) struct Bytes {
    bytes: Vec<u8>,
    // Access is serialized by the owning Shadow state lock. Interior mutation
    // lets final read-only projections memoize value equality, not page proofs.
    identity: RefCell<Option<Identity>>,
    canonical: RefCell<Option<CanonicalIdentity>>,
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            identity: RefCell::new(None),
            canonical: RefCell::new(None),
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
    pub(super) fn capacity(&self) -> usize {
        self.bytes.capacity()
    }

    pub(super) fn write(&mut self, range: Range<usize>, bytes: &[u8]) -> Result<(), Error> {
        let destination = self.bytes.get_mut(range).ok_or(Error::Argument)?;
        if destination.len() != bytes.len() {
            return Err(Error::Argument);
        }
        *self.identity.get_mut() = None;
        *self.canonical.get_mut() = None;
        destination.copy_from_slice(bytes);
        Ok(())
    }

    pub(super) fn merge_gpu(
        &mut self,
        range: Range<usize>,
        previous: &[u8],
        next: &[u8],
    ) -> Result<(), Error> {
        let destination = self.bytes.get_mut(range).ok_or(Error::Argument)?;
        *self.identity.get_mut() = None;
        *self.canonical.get_mut() = None;
        crate::native::virtual_pool::merge_gpu_bytes(destination, previous, next)
    }

    // This is literal value identity, not a current-source or ownership proof.
    // Weak references retain no historical image for a small page fragment.
    pub(super) fn shared(&self, range: &Range<usize>) -> Option<(Arc<Vec<u8>>, usize)> {
        let identity = self.identity.borrow();
        let seed = identity.as_ref()?;
        if range.start < seed.destination.start || range.end > seed.destination.end {
            return None;
        }
        Some((
            seed.source.upgrade()?,
            seed.source_offset + range.start - seed.destination.start,
        ))
    }

    pub(super) fn remember(
        &self,
        range: Range<usize>,
        source: &Arc<Vec<u8>>,
        source_offset: usize,
    ) {
        debug_assert!(range.end <= self.bytes.len());
        debug_assert!(source_offset + range.len() <= source.len());
        if self
            .shared(&range)
            .is_some_and(|(old, offset)| Arc::ptr_eq(&old, source) && offset == source_offset)
        {
            return;
        }
        *self.identity.borrow_mut() = Some(Identity {
            source: Arc::downgrade(source),
            source_offset,
            destination: range,
        });
    }

    pub(super) fn equals_canonical(
        &self,
        range: &Range<usize>,
        witness: CanonicalWitness,
        offset: usize,
    ) -> bool {
        self.canonical.borrow().as_ref().is_some_and(|old| {
            old.witness == witness
                && old.destination.start <= range.start
                && range.end <= old.destination.end
                && old.source_offset + range.start - old.destination.start == offset
        })
    }

    pub(super) fn remember_canonical(
        &self,
        range: Range<usize>,
        witness: CanonicalWitness,
        offset: usize,
    ) {
        if !self.equals_canonical(&range, witness, offset) {
            *self.canonical.borrow_mut() = Some(CanonicalIdentity {
                witness,
                source_offset: offset,
                destination: range,
            });
        }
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
        if self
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
