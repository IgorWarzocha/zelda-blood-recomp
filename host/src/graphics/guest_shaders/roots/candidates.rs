//! May-origins can add admission candidates, but cannot remove fallback access.
use super::*;

pub(super) fn append(
    analysis: &n::Analysis,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
    program: &n::ScalarProgram,
    windows: &mut Vec<Window>,
) {
    // Only expand direct pointers when the immutable bank and full address
    // window are known. A pointer loaded from guest memory is never read here:
    // its producer can still be in this command buffer.
    let info = analysis.program;
    let access = analysis.global_access & (n::ACCESS_READ | n::ACCESS_WRITE);
    let mut word = |bank, byte| banks.word(source, launch, bank, byte);
    let mut extra = Vec::new();
    for (bank, byte, permission, path, shape) in direct_candidates(analysis, banks) {
        if path.depth != 0 {
            continue;
        }
        let Some(pointer) = word(bank, byte)
            .zip(byte.checked_add(4).and_then(|byte| word(bank, byte)))
            .map(|(lo, hi)| u64::from(lo) | u64::from(hi) << 32)
        else {
            continue;
        };
        if pointer == 0 {
            continue;
        }
        let Some(displacement) = shape.displacement.as_ref() else {
            continue;
        };
        let extent = if let Launch::Compute(groups) = launch {
            displacement.evaluate_with(|term| {
                program
                    .evaluator(groups, info.local_size)
                    .evaluate(term, &mut word)
            })
        } else if displacement.terms.is_empty() {
            Some(n::OffsetRange {
                min: displacement.constant,
                max: displacement.constant,
            })
        } else {
            None
        };
        let Some(extent) = extent else { continue };
        let Some((start, end)) = pointer.checked_add_signed(extent.min).zip(
            pointer
                .checked_add_signed(extent.max)
                .and_then(|end| end.checked_add(shape.bytes.into())),
        ) else {
            continue;
        };
        if start >= end
            || windows.iter().chain(&extra).any(|w| {
                w.range.address <= start
                    && w.range
                        .address
                        .checked_add(w.range.size)
                        .is_some_and(|bound| end <= bound)
                    && w.access & permission == permission
            })
        {
            continue;
        }
        extra.push(Window {
            range: Range {
                address: start,
                size: end - start,
            },
            access: permission & access,
        });
    }
    windows.extend(extra);
}

fn direct_candidates<'a>(
    analysis: &'a n::Analysis,
    banks: &'a Banks,
) -> impl Iterator<Item = (u8, u32, u32, n::PointerPath, &'a n::GlobalExtent)> + 'a {
    analysis
        .global_roots
        .iter()
        .map(|r| (r.bank, r.byte, r.access, r.path, &r.extent))
        .chain(analysis.indexed_global_roots.iter().filter_map(|r| {
            // A singleton pointer does not bound an invocation-dependent
            // leaf. Only admit accesses with a fixed leaf displacement here.
            if r.path.depth != 0 || !r.extent.displacement.as_ref()?.terms.is_empty() {
                return None;
            }
            let len = match banks.banks.get(usize::from(r.bank))? {
                Bank::Bytes(bytes) => bytes.len(),
                Bank::Source { len, .. } => *len,
                _ => return None,
            } as u64;
            let end = u64::from(r.byte) + 8;
            // A congruence can have just one complete pointer in this bank
            // without being a fixed offset in the guest instruction.
            (end <= len && end + u64::from(r.stride) > len)
                .then_some((r.bank, r.byte, r.access, r.path, &r.extent))
        }))
}
