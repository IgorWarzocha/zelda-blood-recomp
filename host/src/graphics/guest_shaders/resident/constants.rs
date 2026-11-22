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
    let slice = match device.binding(range.address, range.size) {
        Ok(slice) => slice,
        Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => {
            let mut parts = device
                .binding_parts(range.address, range.size, holes)
                .map_err(fault)?
                .into_iter();
            let Some((address, slice)) = parts.next() else {
                return Ok(None);
            };
            if address != range.address || slice.size() != range.size || parts.next().is_some() {
                return Err(fault(("fragmented NVN shader constant bank", slot, range)));
            }
            slice
        }
        Err(error) => return Err(fault(error)),
    };
    Ok(Some(slice))
}

pub(super) fn read_prefix(
    uses: &[n::ConstantUse],
    slot: usize,
    declared: u64,
    extra_consumer: bool,
) -> u64 {
    // Scene companions retain the original root for another consumption path;
    // fade diagnostics can copy C7 beyond the ordinary shader's static loads.
    if extra_consumer {
        return declared;
    }
    let mut end = 0;
    for used in uses.iter().filter(|used| usize::from(used.bank) == slot) {
        if used.indexed || used.minimum_bytes == 0 {
            return declared;
        }
        // For an unindexed bank this is the maximum end of every static
        // operand, including vector loads and constant texture handles.
        end = end.max(u64::from(used.minimum_bytes));
    }
    if end == 0 {
        declared
    } else {
        declared.min(end)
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
