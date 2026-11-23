//! Keep declared constant-bank bounds separate from required read visibility.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Resolve the whole bank before slicing its read dependency. A prefix must
/// retain every original mapping owner, including a currently unread suffix.
pub(super) fn binding(
    device: &mut Device,
    slot: usize,
    range: Range,
    holes: &mut Vec<nvn::MapVacancy>,
) -> Result<Option<PhysicalSlice>, BootFault> {
    match device
        .binding_coverage(range.address, range.size, holes)
        .map_err(fault)?
    {
        nvn::BindingCoverage::Dense((_, slice)) => Ok(Some(slice)),
        nvn::BindingCoverage::Sparse(parts) if parts.is_empty() => Ok(None),
        nvn::BindingCoverage::Sparse(_) => {
            Err(fault(("fragmented NVN shader constant bank", slot, range)))
        }
    }
}

#[derive(Default)]
pub(super) struct Counters {
    banks: AtomicU64,
    narrowed: AtomicU64,
    declared: AtomicU64,
    reads: AtomicU64,
}

impl Counters {
    pub(super) fn record(&self, declared: u64, reads: u64) {
        self.narrowed
            .fetch_add(u64::from(reads < declared), Ordering::Relaxed);
        self.declared.fetch_add(declared, Ordering::Relaxed);
        self.reads.fetch_add(reads, Ordering::Relaxed);
        let banks = self.banks.fetch_add(1, Ordering::Relaxed) + 1;
        if banks.is_multiple_of(1024) {
            platform::frame_trace::event(
                "nvn_constant_footprints",
                format_args!(
                    "banks={banks} narrowed_banks={} declared_bytes={} read_dependency_bytes={}",
                    self.narrowed.load(Ordering::Relaxed),
                    self.declared.load(Ordering::Relaxed),
                    self.reads.load(Ordering::Relaxed),
                ),
            );
        }
    }
}
