//! Select only the known overlay's VS color basis, from the same sealed
//! affine ranges its root directory and pointer hints refer to.
use super::{Bank, PacketInputs, PhysicalUse, n};
use nvn::scene::FadeOperand;

pub(super) fn vertex(
    recipe: &PacketInputs<'_>,
    spans: &[n::MemorySpan],
    uses: &[PhysicalUse],
) -> Option<FadeOperand> {
    // The exact overlay VS reads color basis vectors at C0[0x170]+0x30..0x70,
    // with two weights at +0x70..0x78. C0[0x178] is SSBO 6's declared bound.
    let Bank::Bytes(driver) = &recipe.banks.banks[0] else {
        return None;
    };
    let base = u64::from_le_bytes(driver.get(0x170..0x178)?.try_into().ok()?);
    let bound = u32::from_le_bytes(driver.get(0x178..0x17c)?.try_into().ok()?);
    if base == 0 || bound < 0x78 {
        return None;
    }
    let guest = base.checked_add(0x30)?;
    let end = base.checked_add(0x78)?;
    let bytes = end - guest;
    let span = spans.iter().find(|s| {
        s.access & n::ACCESS_READ != 0
            && s.guest <= guest
            && s.guest.checked_add(s.bytes).is_some_and(|high| end <= high)
    })?;
    let physical = span.physical.checked_add(guest - span.guest)?;
    let data = uses.iter().find_map(|use_| {
        let offset = physical.checked_sub(use_.range.address())?;
        use_.range.slice(offset, bytes).ok()
    })?;
    Some(FadeOperand { guest, data })
}
