//! Physical input-copy revisions are not guest GPU writes or canonical releases.
use super::*;
use crate::native::range_versions::{LiveVersions, Versions};

pub(super) struct NativeObservation {
    serial: u64,
    original: Option<Versions>,
}

impl NativeObservation {
    pub(super) fn new(runtime: &Runtime, serial: u64) -> Result<Self, Error> {
        Ok(Self {
            serial,
            original: runtime.native_content_snapshot(serial)?,
        })
    }

    pub(super) fn retain_current<T>(
        &self,
        parts: &mut Vec<T>,
        range_version: impl Fn(&T) -> (u64, u64, u64),
    ) -> Result<(), Error> {
        retain_version(self.original.as_ref(), parts, range_version)
    }

    pub(super) fn recheck<T>(
        self,
        runtime: &Runtime,
        parts: &mut Vec<T>,
        range_version: impl Fn(&T) -> (u64, u64, u64),
    ) -> Result<(), Error> {
        if parts.is_empty() {
            return Ok(());
        }
        let current = runtime.native_content_snapshot(self.serial)?;
        // Call after releasing AddressSpace. The immutable root brackets that
        // CPU observation; retain exact range checks only when it changed.
        match (&self.original, &current) {
            (Some(before), Some(after)) if before.same_snapshot(after) => Ok(()),
            (None, None) => Ok(()),
            _ => retain_version(current.as_ref(), parts, range_version),
        }
    }
}

fn retain_version<T>(
    versions: Option<&Versions>,
    parts: &mut Vec<T>,
    range_version: impl Fn(&T) -> (u64, u64, u64),
) -> Result<(), Error> {
    let mut kept = 0;
    for i in 0..parts.len() {
        let (start, end, version) = range_version(&parts[i]);
        let current = versions.map_or(Ok(0), |v| v.version(start, end - start))?;
        if current == version {
            parts.swap(kept, i);
            kept += 1;
        }
    }
    parts.truncate(kept);
    Ok(())
}

#[derive(Clone, Copy)]
pub(in crate::native::replay) struct InputCopy {
    version: u64,
    comparison_reclaims: u64,
}

pub(in crate::native::replay) enum InputCopyReuse {
    Reused,
    Changed,
    MissingBaseline,
    ReclaimedBaseline,
    MissingNativeCoverage,
}

#[derive(Default)]
pub(super) struct Copies {
    clock: u64,
    versions: LiveVersions,
}

impl Copies {
    pub(super) fn current(&self) -> u64 {
        self.clock
    }

    pub(super) fn version(&self, range: &Range<usize>) -> Result<u64, Error> {
        self.versions
            .versions()
            .version(range.start as u64, range.len() as u64)
    }

    pub(super) fn snapshot(&self) -> crate::native::range_versions::Versions {
        self.versions.versions().clone()
    }

    pub(super) fn versions(&self) -> &crate::native::range_versions::Versions {
        self.versions.versions()
    }

    pub(super) fn record(&mut self, ranges: &[Range<usize>]) -> Result<(), Error> {
        if !ranges.is_empty() {
            self.clock = self.clock.checked_add(1).ok_or(Error::Argument)?;
            for range in ranges {
                self.versions
                    .write(range.start as u64, range.len() as u64, self.clock)?;
            }
        }
        Ok(())
    }
}

impl Shadow {
    pub(in crate::native::replay) fn subscribe_input_copy(
        &self,
        offset: u64,
        size: u64,
        version: u64,
        receipt: &crate::native::source_receipt::Receipt,
    ) -> Result<bool, Error> {
        self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state
            .copies
            .versions
            .subscribe(offset, size, version, receipt)
    }
    pub(in crate::native::replay) fn input_copy_snapshot(
        &self,
    ) -> Result<crate::native::range_versions::Versions, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(state.copies.snapshot())
    }

    pub(super) fn note_source_change(&self) -> Result<(), Error> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        self.source_changes
            .try_update(AcqRel, Acquire, |old| old.checked_add(1))
            .map(|_| ())
            .map_err(|_| Error::Argument)
    }

    pub(in crate::native::replay) fn input_copy_version(
        &self,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        Ok(self.input_copy_receipt(offset, size)?.version)
    }

    pub(in crate::native::replay) fn input_copy_receipt(
        &self,
        offset: u64,
        size: u64,
    ) -> Result<InputCopy, Error> {
        self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(InputCopy {
            version: state.copies.versions.version(offset, size)?,
            comparison_reclaims: state.comparison_reclaims,
        })
    }

    // The caller retains the original complete CPU-input proof and checks its
    // exact queued invalidation separately. Recheck physical copies and protect
    // this consumer's bytes together, without reconstructing or reseeding them.
    pub(in crate::native::replay) fn reuse_input_copy(
        &self,
        original: (u64, u64, InputCopy),
        offset: u64,
        size: u64,
        across_body: bool,
        scope: &InputScope,
    ) -> Result<InputCopyReuse, Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if state.copies.versions.version(original.0, original.1)? != original.2.version {
            return Ok(InputCopyReuse::Changed);
        }
        if across_body {
            // Completed prologues compact queued G into these comparison pages.
            // Reclamation can lose G without changing private native bytes;
            // mere presence of later recreated pages cannot renew that witness.
            if state.comparison_reclaims != original.2.comparison_reclaims {
                return Ok(InputCopyReuse::ReclaimedBaseline);
            }
            if !state.page_index.complete.covers(&range) {
                return Ok(InputCopyReuse::MissingBaseline);
            }
        }
        state.queued_inputs.protect(scope, &[range])?;
        Ok(InputCopyReuse::Reused)
    }

    // A mixed admission has already run its ordinary live GPU-owner gates.
    // Retain only its original copied subranges, expressed relative to the
    // complete original request. Its native complement is never copy authority.
    pub(in crate::native::replay) fn reuse_input_copy_parts(
        &self,
        original: (u64, u64, InputCopy),
        offset: u64,
        size: u64,
        copies: &[Range<u64>],
        across_body: bool,
        scope: &InputScope,
    ) -> Result<InputCopyReuse, Error> {
        let consumer = self.range(offset, size)?;
        let complete = self.range(original.0, original.1)?;
        if consumer.start < complete.start || consumer.end > complete.end {
            return Err(Error::Argument);
        }
        let project = |copy: &Range<u64>| -> Result<Option<Range<usize>>, Error> {
            if copy.start >= copy.end || copy.end > original.1 {
                return Err(Error::Argument);
            }
            let start = original.0.checked_add(copy.start).ok_or(Error::Argument)?;
            let copy = self.range(start, copy.end - copy.start)?;
            let lo = consumer.start.max(copy.start);
            let hi = consumer.end.min(copy.end);
            Ok((lo < hi).then_some(lo..hi))
        };
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        // Keep the whole original copy version, never a subrange maximum.
        if state.copies.versions.version(original.0, original.1)? != original.2.version {
            return Ok(InputCopyReuse::Changed);
        }
        // Reclamation can retire native fallback's original G without a copy.
        // Recreated pages cannot renew this mixed admission's witness either.
        if state.comparison_reclaims != original.2.comparison_reclaims {
            return Ok(InputCopyReuse::ReclaimedBaseline);
        }
        let mut at = consumer.start;
        for copy in copies {
            if let Some(range) = project(copy)? {
                if range.start < at {
                    return Err(Error::Argument);
                }
                if !state.queued_inputs.covers(scope, &(at..range.start)) {
                    return Ok(InputCopyReuse::MissingNativeCoverage);
                }
                if across_body && !state.page_index.complete.covers(&range) {
                    return Ok(InputCopyReuse::MissingBaseline);
                }
                at = range.end;
            }
        }
        if !state.queued_inputs.covers(scope, &(at..consumer.end)) {
            return Ok(InputCopyReuse::MissingNativeCoverage);
        }
        // Check every original baseline before installing any new protection.
        // The exact current scope must ALREADY cover the native complement
        // through range_span's live source gates. A version stamp alone does not.
        for copy in copies {
            if let Some(range) = project(copy)? {
                state
                    .queued_inputs
                    .protect(scope, std::slice::from_ref(&range))?;
            }
        }
        Ok(InputCopyReuse::Reused)
    }

    pub(in crate::native::replay) fn protect_gpu_read(
        &self,
        offset: u64,
        size: u64,
        scope: &InputScope,
    ) -> Result<(), Error> {
        let range = self.range(offset, size)?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let cuts = sealed_input_ranges(&mut state, range);
        state.queued_inputs.protect(scope, &cuts)
    }
}

pub(super) fn sealed_input_ranges(state: &mut State, range: Range<usize>) -> Vec<Range<usize>> {
    // A new body's own producer still needs its initial CPU prologue.
    // Preserve older sealed bytes even if their writer retires before
    // this read's prologue is recorded; do not claim guest writer ownership.
    let State { writers, .. } = state;
    let sealed = |w: &Writer| {
        if !(w.sealed || w.submitted) {
            return None;
        }
        let lo = range.start.max(w.range.start);
        let hi = range.end.min(w.range.end);
        (lo < hi).then_some(lo..hi)
    };
    let mut cuts = if writers.len() > 8 {
        let mut cuts = Vec::new();
        writers.visit_overlapping(range.clone(), |writer| {
            if let Some(range) = sealed(writer) {
                cuts.push(range);
            }
        });
        cuts
    } else {
        writers.iter().filter_map(sealed).collect()
    };
    union(&mut cuts);
    cuts
}
