//! Independent comparison values, never source authority.
use super::{Comparison, Error};
use std::ops::{Deref, Range};
use std::sync::{Arc, Weak};
mod capture;
pub(super) use capture::Adoption;

enum Value {
    Owned(Arc<Vec<u8>>),
    Captured {
        source: Arc<capture::Lease>,
        offset: usize,
        size: usize,
    },
}

struct Identity {
    source: Weak<Vec<u8>>,
    source_offset: usize,
    destination: Range<usize>,
}

pub(super) struct Bytes {
    value: Value,
    identity: Option<Identity>,
    // Local to this value owner; exhaustion disables equality reuse forever.
    revision: u64,
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            value: Value::Owned(Arc::new(bytes)),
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
        match &self.value {
            Value::Owned(bytes) => bytes,
            Value::Captured {
                source,
                offset,
                size,
            } => &source.bytes[*offset..*offset + *size],
        }
    }
}

impl Bytes {
    /// Independent comparison owners may share their initial equal value.
    /// Mutations still detach as needed and clear identity.
    pub(super) fn equal_pair(bytes: Vec<u8>) -> (Self, Self) {
        let size = bytes.len();
        let first = Self::from(bytes);
        let Value::Owned(bytes) = &first.value else {
            unreachable!()
        };
        let second = Self {
            value: Value::Owned(bytes.clone()),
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
        match &self.value {
            Value::Owned(bytes) => bytes.capacity(),
            // Reclamation accounts local page payload, not physical release
            // of a shared capture. Its lease separately charges the full owner.
            Value::Captured { size, .. } => *size,
        }
    }

    pub(super) fn write(
        &mut self,
        range: Range<usize>,
        bytes: &[u8],
        traffic: &mut Traffic,
    ) -> Result<(), Error> {
        self.check_write(&range, bytes.len())?;
        self.changed();
        if range.len() == self.len()
            && match &self.value {
                Value::Owned(old) => Arc::strong_count(old) != 1,
                Value::Captured { .. } => true,
            }
        {
            // A complete replacement does not consume any old bytes. Keep
            // existing snapshots alive without cloning this old page first.
            if matches!(self.value, Value::Owned(_)) {
                traffic.replaced += bytes.len() as u64;
            }
            self.value = Value::Owned(Arc::new(bytes.to_vec()));
        } else {
            let (owned, detached) = self.make_mut();
            owned[range].copy_from_slice(bytes);
            traffic.detached += detached as u64;
        }
        traffic.copied += bytes.len() as u64;
        Ok(())
    }

    fn check_write(&self, range: &Range<usize>, size: usize) -> Result<(), Error> {
        if self.get(range.clone()).is_none_or(|dst| dst.len() != size) {
            return Err(Error::Argument);
        }
        Ok(())
    }

    fn make_mut(&mut self) -> (&mut Vec<u8>, usize) {
        let mut detached = 0;
        if let Value::Captured { .. } = self.value {
            detached = self.len();
            self.value = Value::Owned(Arc::new(self.to_vec()));
        }
        let Value::Owned(bytes) = &mut self.value else {
            unreachable!()
        };
        // Capture the actual clone by comparing payload pointers, not a
        // racy strong-count sample (the last other strong owner can drop).
        let before = bytes.as_ptr();
        let bytes = Arc::make_mut(bytes);
        detached += usize::from(bytes.as_ptr() != before) * bytes.len();
        (bytes, detached)
    }

    pub(super) fn merge_gpu(
        &mut self,
        range: Range<usize>,
        previous: &[u8],
        next: &[u8],
        traffic: &mut Traffic,
    ) -> Result<(), Error> {
        self.get(range.clone()).ok_or(Error::Argument)?;
        self.changed();
        let (bytes, detached) = self.make_mut();
        traffic.detached += detached as u64;
        crate::native::virtual_pool::merge_gpu_bytes(&mut bytes[range], previous, next)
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
        match &self.value {
            // Do not export a source owner via the weak identity either: a
            // sibling may have kept that oversized capture alive by lease.
            Value::Owned(bytes) => (bytes.clone(), range.start),
            // Inherited values can outlive this baseline and its lease. Only
            // the requested fragment leaves the charged comparison state.
            Value::Captured { .. } => (Arc::new(self[range.clone()].to_vec()), 0),
        }
    }

    pub(super) fn copy_seed(
        &mut self,
        at: usize,
        source: &Comparison,
        source_offset: usize,
        size: usize,
        adoption: &mut Adoption,
        traffic: &mut Traffic,
    ) -> Result<bool, Error> {
        let end = source_offset.checked_add(size).ok_or(Error::Argument)?;
        let mut reused = true;
        source.visit(source_offset..end, |relative, bytes, offset, len| {
            reused &= self.copy_shared(
                at.checked_add(relative).ok_or(Error::Argument)?,
                bytes,
                offset,
                len,
                source.same_flat(bytes).then_some(&mut *adoption),
                traffic,
            )?;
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
        adoption: Option<&mut Adoption>,
        traffic: &mut Traffic,
    ) -> Result<bool, Error> {
        let end = at.checked_add(size).ok_or(Error::Argument)?;
        let source_end = source_offset.checked_add(size).ok_or(Error::Argument)?;
        let bytes = source
            .get(source_offset..source_end)
            .ok_or(Error::Argument)?;
        let range = at..end;
        if end > self.len() {
            return Err(Error::Argument);
        }
        let own_match = match &self.value {
            Value::Owned(bytes) => Arc::ptr_eq(bytes, source) && at == source_offset,
            Value::Captured {
                source: held,
                offset,
                ..
            } => Arc::ptr_eq(&held.bytes, source) && offset + at == source_offset,
        };
        if own_match
            || self
                .shared(&range)
                .is_some_and(|(old, offset)| Arc::ptr_eq(&old, source) && offset == source_offset)
        {
            return Ok(true);
        }
        if at == 0 && size == self.len() {
            traffic.full_seed += size as u64;
            if source_offset == 0 && size == source.len() && source.capacity() == size {
                self.changed();
                self.value = Value::Owned(source.clone());
                traffic.adopted += size as u64;
                return Ok(false);
            }
            if let Some(lease) = adoption.and_then(|adoption| adoption.lease(source)) {
                self.changed();
                self.value = Value::Captured {
                    source: lease,
                    offset: source_offset,
                    size,
                };
                traffic.adopted += size as u64;
                return Ok(false);
            }
        }
        self.write(range.clone(), bytes, traffic)?;
        self.identity = Some(Identity {
            source: Arc::downgrade(source),
            source_offset,
            destination: range,
        });
        Ok(false)
    }
}

#[derive(Default)]
pub(super) struct Traffic {
    copied: u64,
    detached: u64,
    replaced: u64,
    full_seed: u64,
    adopted: u64,
}

impl Traffic {
    pub(super) fn report(self, cause: Cause) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        #[derive(Default)]
        struct Totals {
            batches: AtomicU64,
            copied: AtomicU64,
            detached: AtomicU64,
            replaced: AtomicU64,
            full_seed: AtomicU64,
            adopted: AtomicU64,
        }
        static TOTALS: [std::sync::OnceLock<Totals>; 4] = [const { std::sync::OnceLock::new() }; 4];
        if self.copied == 0 && self.adopted == 0 && self.detached == 0 {
            return;
        }
        let totals = TOTALS[cause as usize].get_or_init(Totals::default);
        totals.copied.fetch_add(self.copied, Relaxed);
        totals.detached.fetch_add(self.detached, Relaxed);
        totals.replaced.fetch_add(self.replaced, Relaxed);
        totals.full_seed.fetch_add(self.full_seed, Relaxed);
        totals.adopted.fetch_add(self.adopted, Relaxed);
        let batches = totals.batches.fetch_add(1, Relaxed) + 1;
        if batches.is_power_of_two() {
            eprintln!(
                "nvn: comparison writes cause={cause:?} batches={batches} copied_bytes={} detached_page_bytes={} full_replacements_of_shared_bytes={} full_seed_bytes={} adopted_seed_bytes={} baseline_capture_charge_bytes={}; CPU comparison copy bytes only, excludes initialization, delta merge stores and uploads",
                totals.copied.load(Relaxed),
                totals.detached.load(Relaxed),
                totals.replaced.load(Relaxed),
                totals.full_seed.load(Relaxed),
                totals.adopted.load(Relaxed),
                capture::charge(),
            );
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Cause {
    Prologue,
    ReadySeed,
    FrozenSeed,
    Publication,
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
