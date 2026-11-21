//! Keep declared constant-bank bounds separate from required read visibility.
use super::*;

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
    banks: u64,
    narrowed: u64,
    declared: u64,
    reads: u64,
}

impl Counters {
    pub(super) fn record(&mut self, declared: u64, reads: u64) {
        self.banks += 1;
        self.narrowed += u64::from(reads < declared);
        self.declared += declared;
        self.reads += reads;
        if self.banks.is_multiple_of(1024) {
            platform::frame_trace::event(
                "nvn_constant_footprints",
                format_args!(
                    "banks={} narrowed_banks={} declared_bytes={} read_dependency_bytes={}",
                    self.banks, self.narrowed, self.declared, self.reads,
                ),
            );
        }
    }
}
