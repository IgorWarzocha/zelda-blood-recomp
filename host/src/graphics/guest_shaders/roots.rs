//! The compiler's guarded global directory includes only currently bound
//! storage and uniform ranges, and additional source-proven range candidates.
pub(super) mod indexed;
use super::{banks::Bank, *};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Window {
    pub range: Range,
    pub access: u32,
}

#[derive(Clone, Copy)]
pub(super) struct ResolvedWindow {
    pub range: Range,
    pub physical: u64,
    pub access: u32,
}

/// Constant and span BDAs here come from the already-resolved owners that the
/// command packet keeps alive. Encoding does not lookup guest memory.
pub(super) fn span_bytes(spans: &[n::MemorySpan]) -> Vec<u8> {
    words(spans.iter().copied().flat_map(n::MemorySpan::words))
}

pub(super) fn state(
    constants: [n::ConstantBank; n::CBUF_COUNT],
    memory: (u64, u32),
    image: (u64, u32),
    fault_address: u64,
    driver: super::stages::RootWords,
) -> n::RootState {
    n::RootState {
        flags: driver.flags,
        constants,
        memory_address: memory.0,
        memory_count: memory.1,
        image_address: image.0,
        image_count: image.1,
        fault_address,
        alpha_reference: driver.alpha_reference,
        first_mesh_group: driver.first_mesh_group,
        ..Default::default()
    }
}

pub(super) fn windows(
    analysis: &n::Analysis,
    bindings: &Bindings,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
) -> Vec<Window> {
    let access = analysis.global_access & (n::ACCESS_READ | n::ACCESS_WRITE);
    if access == 0 {
        return Vec::new();
    }
    let info = analysis.program;
    let mut windows = Vec::new();
    let mut add = |range: Range, access| {
        if range.address != 0 && range.size != 0 && access != 0 {
            windows.push(Window { range, access });
        }
    };
    for &range in &bindings.ubo[..usize::from(info.driver.uniform_buffers)] {
        add(range, access & n::ACCESS_READ);
    }
    for &range in &bindings.ssbo[..usize::from(info.driver.storage_buffers)] {
        add(range, access);
    }
    // Only expand direct pointers when the immutable bank and full address
    // window are known. A pointer loaded from guest memory is never read here:
    // its producer can still be in this command buffer.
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
            displacement.evaluate(&mut word, groups, info.local_size)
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
    windows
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

/// Partition *resident* overlapping intervals by exact access. Preserve a
/// range owner across interior edges when it proves continuity over that edge.
/// Adjacency of guest or physical addresses alone does not prove it.
pub(super) fn disjoint(windows: &[ResolvedWindow]) -> Vec<n::MemorySpan> {
    #[derive(Default)]
    struct Edge {
        added: Vec<usize>,
        removed: Vec<usize>,
    }
    let mut edges = BTreeMap::<u64, Edge>::new();
    for (i, window) in windows.iter().enumerate() {
        edges.entry(window.range.address).or_default().added.push(i);
        edges
            .entry(window.range.address + window.range.size)
            .or_default()
            .removed
            .push(i);
    }
    let mut spans = Vec::<n::MemorySpan>::new();
    let mut owners = BTreeSet::<(Reverse<u64>, usize)>::new();
    let mut active = [0; 2];
    let mut previous = 0;
    let mut previous_owner = None;
    for (address, edge) in edges {
        let access = (if active[0] > 0 { n::ACCESS_READ } else { 0 })
            | (if active[1] > 0 { n::ACCESS_WRITE } else { 0 });
        if access != 0
            && let Some(&(_, owner)) = owners.first()
        {
            let window = &windows[owner];
            if previous_owner == Some(owner)
                && let Some(last) = spans
                    .last_mut()
                    .filter(|last| last.access == access && last.guest + last.bytes == previous)
            {
                last.bytes += address - previous;
            } else {
                spans.push(n::MemorySpan {
                    guest: previous,
                    physical: window.physical + (previous - window.range.address),
                    bytes: address - previous,
                    access,
                });
            }
            previous_owner = Some(owner);
        }
        previous = address;
        for (delta, ids) in [(-1, edge.removed), (1, edge.added)] {
            for id in ids {
                let window = &windows[id];
                let owner = (Reverse(window.range.address + window.range.size), id);
                if delta < 0 {
                    owners.remove(&owner);
                } else {
                    owners.insert(owner);
                }
                for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
                    if window.access & bit != 0 {
                        active[i] += delta;
                    }
                }
            }
        }
    }
    spans
}

/// Keep the compiler's slot order, including unknown slots. Never chase a
/// guest pointer for a hint. The shader checks width/address/access and falls
/// through to the same admitted directory on every miss.
pub(super) fn hint_pointers(
    analysis: &n::Analysis,
    banks: &Banks,
    source: &n::Source,
    launch: Launch,
) -> Vec<Option<u64>> {
    analysis
        .global_hint_keys()
        .iter()
        .map(|key| {
            if key.path.depth != 0 {
                return None;
            }
            let lo = banks.word(source, launch, key.bank, key.byte)?;
            let hi = banks.word(source, launch, key.bank, key.byte.checked_add(4)?)?;
            Some(u64::from(lo) | (u64::from(hi) << 32))
        })
        .collect()
}

pub(super) fn hint_spans(pointers: &[Option<u64>], spans: &[n::MemorySpan]) -> Vec<n::MemorySpan> {
    let mut hints: Vec<_> = pointers
        .iter()
        .map(|pointer| {
            pointer
                .and_then(|pointer| {
                    let i = spans
                        .partition_point(|span| span.guest <= pointer)
                        .checked_sub(1)?;
                    let span = spans[i];
                    (pointer - span.guest < span.bytes).then_some(span)
                })
                .unwrap_or_default()
        })
        .collect();
    hints.truncate(
        hints
            .iter()
            .rposition(|span| span.bytes != 0)
            .map_or(0, |i| i + 1),
    );
    hints
}

pub(super) fn words(words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}
