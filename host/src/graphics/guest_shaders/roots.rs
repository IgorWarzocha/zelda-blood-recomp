//! Consumer access plans and the compiler's guarded global address directory.
mod candidates;
pub(super) mod indexed;
mod plan;
use super::{banks::Bank, *};
pub(super) use plan::{Bounds as AccessBounds, Program as AccessProgram, windows};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap},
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

/// Partition *resident* overlapping intervals by exact access. Preserve a
/// range owner across interior edges when it proves continuity over that edge.
/// Adjacency of guest or physical addresses alone does not prove it.
pub(super) fn disjoint(windows: &[ResolvedWindow]) -> Vec<n::MemorySpan> {
    // One sorted event array replaces per-edge tree nodes and added/removed
    // vectors. The heap chooses the same longest-lived original range owner.
    let mut edges = Vec::with_capacity(windows.len() * 2);
    for (i, window) in windows.iter().enumerate() {
        if window.range.size == 0 {
            continue;
        }
        edges.push((window.range.address, true, i));
        edges.push((window.range.address + window.range.size, false, i));
    }
    edges.sort_unstable();
    let mut spans = Vec::<n::MemorySpan>::with_capacity(windows.len());
    let mut owners = BinaryHeap::<(u64, Reverse<usize>)>::with_capacity(windows.len());
    let mut active = [0; 2];
    let mut previous = 0;
    let mut previous_owner = None;
    for edge in edges.chunk_by(|a, b| a.0 == b.0) {
        let address = edge[0].0;
        let access = (if active[0] > 0 { n::ACCESS_READ } else { 0 })
            | (if active[1] > 0 { n::ACCESS_WRITE } else { 0 });
        if access != 0
            && let Some(&(_, Reverse(owner))) = owners.peek()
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
        for &(_, added, id) in edge {
            let window = &windows[id];
            if added {
                owners.push((window.range.address + window.range.size, Reverse(id)));
            }
            for (i, bit) in [n::ACCESS_READ, n::ACCESS_WRITE].into_iter().enumerate() {
                if window.access & bit != 0 {
                    active[i] += if added { 1 } else { -1 };
                }
            }
        }
        // Shorter expired ranges cannot outrank the live maximum. Remove them
        // when they reach the top, without per-end tree lookup/removal.
        while owners.peek().is_some_and(|(end, _)| *end <= address) {
            owners.pop();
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
