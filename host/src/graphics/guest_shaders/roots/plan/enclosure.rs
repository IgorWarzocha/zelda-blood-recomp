//! A proved unsigned addend can narrow fallback without observing its value.
use super::*;

pub(super) fn clip(
    root: &n::IndexedGlobalRoot,
    (byte, len): (usize, usize),
    displacement: &n::GlobalDisplacement,
    bound: &[Window],
    word: &mut impl FnMut(u8, u32) -> Option<u32>,
    output: &mut Vec<Window>,
) -> Result<(), Failure> {
    let extent = displacement
        .evaluate_with(|term| Some(term.static_range().unwrap_or((0, u32::MAX))))
        .ok_or(Failure::Expression)?;
    // Keep declaration overflow on its original mapping/fault path.
    if bound
        .iter()
        .any(|w| w.range.address.checked_add(w.range.size).is_none())
    {
        return Err(Failure::Boundary);
    }
    let watermark = output.len();
    let result = (byte..=len - 8)
        .step_by(root.stride as usize)
        .try_for_each(|at| {
            let at = u32::try_from(at).map_err(|_| Failure::Boundary)?;
            let pointer = word(root.bank, at)
                .zip(at.checked_add(4).and_then(|at| word(root.bank, at)))
                .map(|(lo, hi)| u64::from(lo) | u64::from(hi) << 32)
                .ok_or(Failure::Authority)?;
            let start = pointer
                .checked_add_signed(extent.min)
                .ok_or(Failure::Boundary)?;
            let end = pointer
                .checked_add_signed(extent.max)
                .and_then(|end| end.checked_add(u64::from(root.extent.bytes)))
                .ok_or(Failure::Boundary)?;
            output.extend(bound.iter().filter_map(|window| {
                let lo = start.max(window.range.address);
                let hi = end.min(window.range.address + window.range.size);
                (lo < hi && window.access & n::ACCESS_READ != 0).then(|| Window {
                    range: Range {
                        address: lo,
                        size: hi - lo,
                    },
                    access: n::ACCESS_READ,
                })
            }));
            Ok(())
        });
    if result.is_err() {
        output.truncate(watermark);
    }
    result
}
