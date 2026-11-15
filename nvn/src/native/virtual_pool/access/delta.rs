//! Merge checked GPU deltas into current canonical fragments, not byte-run lists.
use super::*;
use std::ops::Range;

pub(super) fn changed_ranges(
    previous_gpu: &[u8],
    gpu: &[u8],
    coverage: &[Range<usize>],
) -> Result<Vec<Range<usize>>, Error> {
    if previous_gpu.len() != gpu.len() {
        return Err(Error::Argument.context("inherited GPU delta extent"));
    }
    let mut changed = Vec::with_capacity(coverage.len());
    for range in coverage {
        if range.start >= range.end || range.end > gpu.len() {
            return Err(Error::Argument.context("inherited GPU delta coverage"));
        }
        if previous_gpu[range.clone()] != gpu[range.clone()] {
            changed.push(range.clone());
        }
    }
    Ok(changed)
}

pub(super) fn merge_changed(
    address: u64,
    expected: &[u8],
    previous_gpu: &[u8],
    gpu: &[u8],
    current: &mut [u8],
    coverage: &[Range<usize>],
) -> Result<(), Error> {
    if expected.len() != gpu.len() || previous_gpu.len() != gpu.len() || current.len() != gpu.len()
    {
        return Err(Error::Argument.context("inherited GPU delta extent"));
    }
    for range in coverage {
        if range.start >= range.end || range.end > gpu.len() {
            return Err(Error::Argument.context("inherited GPU delta coverage"));
        }
        let page = PublishPage {
            offset: range.start as u64,
            expected: &expected[range.clone()],
            previous_gpu: &previous_gpu[range.clone()],
            gpu: &gpu[range.clone()],
            ownership_proof: None,
        };
        let current = &mut current[range.clone()];
        verify_gpu_bytes(&page, current, address)?;
        merge_gpu_bytes(current, page.previous_gpu, page.gpu)?;
        // Only merged CURRENT bytes are stored in this envelope. Unchanged
        // holes retain their actual canonical values, never the GPU replica.
    }
    Ok(())
}
