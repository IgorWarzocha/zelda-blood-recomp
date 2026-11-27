//! A real CPU observation belongs to its exact released device bytes. Splitting
//! a host work fragment does not revoke it; any overlapping writer, CPU seed,
//! publication or retirement removes its live interval before another loan.
use super::*;
use std::sync::{Mutex, MutexGuard};

/// Original exact release ledger. Every overlapping physical writer revokes
/// here before admission. A detached CPU publication holds this owner from
/// the live release check through the mapped copy and canonical publication.
#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory) struct HostReleases(Arc<Mutex<ReleaseState>>);

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct ReleaseState {
    pub(in crate::graphics::guest_memory) ranges: Intervals<HostVisible>,
    pub(in crate::graphics::guest_memory) lineage: Option<nvn::scene::PostprocessLineage>,
}

impl ReleaseState {
    pub(in crate::graphics::guest_memory) fn fill_raw_release_gaps(
        &mut self,
        spans: &[nvn::PhysicalSlice],
        receipt: &nvn::Submission,
    ) -> usize {
        let mut gaps = Vec::new();
        for span in spans {
            let range = span.address()..span.address() + span.size();
            gaps.extend(self.ranges.holes(&range));
        }
        if !gaps.is_empty() {
            super::writes::coalesce(&mut gaps);
            self.ranges
                .set_disjoint(&gaps, HostVisible::new(receipt.clone()));
        }
        gaps.len()
    }
}

impl HostReleases {
    pub(in crate::graphics::guest_memory) fn lock(&self) -> MutexGuard<'_, ReleaseState> {
        // After an interrupted mutation, neither release nor absence is a proof.
        self.0.lock().expect("poisoned NVN host release ledger")
    }
}

#[derive(Clone)]
pub(in crate::graphics::guest_memory) struct HostVisible(Arc<Released>);

struct Released {
    receipt: nvn::Submission,
    // Keep one small actual observation per original release. This is neither
    // speculative readback nor a history indexed only by guest addresses.
    observed: Mutex<Option<Observed>>,
}

struct Observed {
    physical: u64,
    size: usize,
    bytes: [u8; 16],
}

impl PartialEq for HostVisible {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl HostVisible {
    pub(super) fn new(receipt: nvn::Submission) -> Self {
        Self(Arc::new(Released {
            receipt,
            observed: Mutex::new(None),
        }))
    }

    pub(in crate::graphics::guest_memory) fn receipt(&self) -> &nvn::Submission {
        &self.0.receipt
    }

    /// Only the actual native read admission can select an early observation.
    /// The owner retains the accepted release and exact physical slice; equality
    /// of tail values alone does not make another alias interval current.
    pub(in crate::graphics::guest_memory) fn native_observation(
        &self,
        span: &nvn::PhysicalSlice,
        writer: &nvn::Submission,
    ) -> Option<nvn::HostObservation> {
        let receipt = self.receipt();
        // The exact retained alias interval is revoked by every overlapping
        // writer. A later write elsewhere on the page may advance its version
        // without changing this fragment's original release.
        (receipt.same_timeline(writer) && receipt.value() <= writer.value())
            .then(|| receipt.host_observation(span))
            .flatten()
    }

    pub(in crate::graphics::guest_memory) fn observed<const N: usize>(
        &self,
        physical: u64,
    ) -> Result<Option<[u8; N]>, BootFault> {
        if N > 16 {
            return Ok(None);
        }
        let observed = self.0.observed.lock().map_err(fault)?;
        Ok(observed
            .as_ref()
            .filter(|value| value.physical == physical && value.size == N)
            .map(|value| value.bytes[..N].try_into().unwrap()))
    }

    /// Called only after checking the original receipt's successful completion
    /// and copying these mapped raw bytes under the device and live guard loan.
    pub(in crate::graphics::guest_memory) fn remember<const N: usize>(
        &self,
        physical: u64,
        value: &[u8; N],
    ) -> Result<(), BootFault> {
        if N <= 16 {
            let mut bytes = [0; 16];
            bytes[..N].copy_from_slice(value);
            *self.0.observed.lock().map_err(fault)? = Some(Observed {
                physical,
                size: N,
                bytes,
            });
        }
        Ok(())
    }
}

impl Aliases {
    pub(in crate::graphics::guest_memory) fn host_observation(
        &self,
        range: Range<u64>,
    ) -> Option<HostVisible> {
        self.host_visible.observation(range)
    }
}

impl HostReleases {
    pub(in crate::graphics::guest_memory) fn observation(
        &self,
        range: Range<u64>,
    ) -> Option<HostVisible> {
        let releases = self.lock();
        let (part, original) = releases.ranges.overlaps(range.clone()).next()?;
        (part == range).then(|| original.clone())
    }
}
