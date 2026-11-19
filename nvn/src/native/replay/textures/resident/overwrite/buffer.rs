//! A full clear replaces exact buffer texels without consuming their old output.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::pools::Shadow;
use std::ops::Range;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};

pub(super) struct BufferOverwrite {
    shadow: Arc<Shadow>,
    backing: Span,
    coverage: Texels,
    cuts: Vec<Range<usize>>,
}

impl Executor {
    pub(super) fn prepare_clear_buffer_overwrite(
        &self,
        runtime: &DeviceSession,
        backing: Span,
        coverage: &Texels,
    ) -> Result<Option<BufferOverwrite>, Error> {
        if backing.cpu_address.is_some() && !runtime.native_gpu_guard_active() {
            observe(Decision::Unguarded, backing, coverage);
            return Ok(None);
        }
        let Some(pool) = self.memory.pools.get(&backing.serial) else {
            observe(Decision::NoBuffer, backing, coverage);
            return Ok(None);
        };
        let shadow = pool.shadow.clone();
        // Reject frozen publications and changed original CPU ownership, not
        // merely a later native version. This clear supersedes actual writers.
        if !shadow.transferable(backing.offset, backing.size, coverage)? {
            observe(Decision::ExistingBoundary, backing, coverage);
            return Ok(None);
        }
        self.buffer_alias_dependency(runtime, &[backing], Some(backing.serial))?;
        let base = usize::try_from(backing.offset).map_err(|_| Error::Argument)?;
        let cuts = coverage
            .iter()
            .map(|r| {
                Ok(base.checked_add(r.start).ok_or(Error::Argument)?
                    ..base.checked_add(r.end).ok_or(Error::Argument)?)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Some(BufferOverwrite {
            shadow,
            backing,
            coverage: coverage.clone(),
            cuts,
        }))
    }
}

impl BufferOverwrite {
    pub(super) fn matches_baseline(&self, canonical: &Arc<Vec<u8>>) -> Result<bool, Error> {
        let (expected, _previous_gpu) = self
            .shadow
            .transfer_baseline(self.backing.offset, canonical.clone())?;
        let mut equal = true;
        for range in self.coverage.iter() {
            expected.visit(range.clone(), |at, bytes, offset, length| {
                let start = range.start + at;
                equal &= canonical[start..start + length] == bytes[offset..offset + length];
                Ok(())
            })?;
        }
        // Do not launder a CPU store between the first owner check and this
        // internal canonical capture into a new conflict witness.
        if !equal
            || !self
                .shadow
                .transferable(self.backing.offset, self.backing.size, &self.coverage)?
        {
            observe(Decision::ChangedWitness, self.backing, &self.coverage);
            return Ok(false);
        }
        observe(Decision::Admitted, self.backing, &self.coverage);
        Ok(true)
    }

    /// Called only after the real clear and its new image owner exist.
    pub(super) fn commit(self) -> Result<(), Error> {
        // Frozen tickets were rejected; this cuts only unpublished texels.
        // The existing transfer also protects earlier body buffer users from
        // later CPU prologues and preserves every padding/uncleared writer.
        self.shadow.relinquish_ranges(&self.cuts)?;
        observe(Decision::Committed, self.backing, &self.coverage);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Decision {
    Unguarded,
    NoBuffer,
    ExistingBoundary,
    ChangedWitness,
    Admitted,
    Committed,
}

fn observe(decision: Decision, backing: Span, coverage: &[Range<usize>]) {
    static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    let count = COUNTS[decision as usize].fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        let texels: usize = coverage.iter().map(|r| r.len()).sum();
        eprintln!(
            "nvn.clear_buffer_overwrite decision={decision:?} count={count} backing_bytes={} requested_texel_ranges={} requested_texel_bytes={texels}; exact overwrite ownership only, original CPU proof and physical completion retained",
            backing.size,
            coverage.len(),
        );
    }
}
