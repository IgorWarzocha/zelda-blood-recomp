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
