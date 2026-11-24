//! Separate logical selection inputs from emitted native memory consumers.
use std::{collections::BTreeMap, ops::Range, sync::Arc};

use crate::{
    interface::{CBUF_COUNT, ConstantUse},
    program::Stage,
};

pub(crate) const FIRST_INSTANCE_BYTE: u32 = 0x644;

/// Scalar NVN C0 group counts are exactly the native compute dispatch dimensions.
pub(crate) fn compute_group_axis(byte: u32) -> Option<u32> {
    match byte {
        4 => Some(0),
        8 => Some(1),
        12 => Some(2),
        _ => None,
    }
}

pub(super) struct Banks {
    stage: Stage,
    logical: BTreeMap<u8, ConstantUse>,
    native: BTreeMap<u8, ConstantUse>,
    first_instance_constant: bool,
    compute_group_reads: u8,
    mesh_group_reads: u8,
    ranges: [Option<Vec<Range<u32>>>; CBUF_COUNT],
}

impl Banks {
    pub(super) fn new(stage: Stage) -> Self {
        Self {
            stage,
            logical: BTreeMap::new(),
            native: BTreeMap::new(),
            first_instance_constant: false,
            compute_group_reads: 0,
            mesh_group_reads: 0,
            ranges: std::array::from_fn(|_| Some(Vec::new())),
        }
    }

    pub(super) fn add(
        &mut self,
        bank: u32,
        byte: u32,
        bytes: u32,
        indexed: bool,
        scalar_native: bool,
    ) {
        if bank >= CBUF_COUNT as u32 {
            return;
        }
        record(&mut self.logical, bank as u8, byte, bytes, indexed);
        add_range(&mut self.ranges[bank as usize], byte, bytes, indexed);
        // Literal scalar compute C0 group counts are provided by NumWorkgroups.
        // The logical bank still carries the original words for source selection.
        // Vector fast paths, dynamic indexing and subword accesses keep memory.
        if scalar_native && !indexed && self.stage == Stage::Compute
            && bank == 0 && bytes == 4 && compute_group_axis(byte).is_some()
        {
            return;
        }
        // GPU-produced driver words still required by physical memory reads.
        // Unknown/indexed reads cannot exclude any of these words.
        if bank == 0 {
            if self.stage == Stage::Compute {
                self.compute_group_reads |= word_mask(&[4, 8, 12], byte, bytes, indexed);
            } else {
                self.mesh_group_reads |= word_mask(&[0x8e0, 0x8e4, 0x8e8, 0x8f0], byte, bytes, indexed);
            }
        }
        // Only exact scalar vertex loads are supplied by Vulkan BaseInstance.
        // Other stages, dynamic indices, partial words and vector fast paths
        // still consume the physical driver bank and its indirect patch.
        if scalar_native
            && !indexed
            && self.stage == Stage::Vertex
            && bank == 0
            && byte == FIRST_INSTANCE_BYTE
            && bytes == 4
        {
            return;
        }
        record(&mut self.native, bank as u8, byte, bytes, indexed);
        self.first_instance_constant |= bank == 0
            && (indexed
                || (byte < FIRST_INSTANCE_BYTE + 4
                    && byte.saturating_add(bytes) > FIRST_INSTANCE_BYTE));
    }

    pub(super) fn finish(self) -> (
        Vec<ConstantUse>,
        Vec<ConstantUse>,
        bool,
        u8,
        u8,
        [Option<Arc<[Range<u32>]>>; CBUF_COUNT],
    ) {
        (
            self.logical.into_values().collect(),
            self.native.into_values().collect(),
            self.first_instance_constant,
            self.compute_group_reads,
            self.mesh_group_reads,
            self.ranges.map(|ranges| ranges.filter(|r| !r.is_empty()).map(Arc::from)),
        )
    }
}

fn word_mask(words: &[u32], byte: u32, bytes: u32, indexed: bool) -> u8 {
    if indexed || bytes == 0 {
        return (1 << words.len()) - 1;
    }
    words.iter().enumerate().fold(0, |mask, (i, &start)| {
        mask | (u8::from(byte < start + 4 && byte.saturating_add(bytes) > start) << i)
    })
}

fn record(banks: &mut BTreeMap<u8, ConstantUse>, bank: u8, byte: u32, bytes: u32, indexed: bool) {
    let used = banks.entry(bank).or_insert(ConstantUse {
        bank,
        minimum_bytes: 0,
        indexed: false,
    });
    used.minimum_bytes = used.minimum_bytes.max(byte.saturating_add(bytes));
    used.indexed |= indexed;
}

// Include logical consumers as well as emitted loads. Small/unaligned reads
// retain their containing words, and one unknown access revokes narrowing for
// the whole bank. Keep the source proof and later hazard planning bounded.
const MAX_RANGES: usize = 64;

fn add_range(ranges: &mut Option<Vec<Range<u32>>>, byte: u32, bytes: u32, indexed: bool) {
    let Some(end) = byte.checked_add(bytes).and_then(|end| end.checked_next_multiple_of(4)) else {
        *ranges = None;
        return;
    };
    if indexed || bytes == 0 {
        *ranges = None;
        return;
    }
    let Some(rows) = ranges.as_mut() else { return };
    let start = byte & !3;
    let first = rows.partition_point(|r| r.end < start);
    let last = rows.partition_point(|r| r.start <= end);
    if first < last {
        let start = start.min(rows[first].start);
        let end = end.max(rows[last - 1].end);
        if first + 1 == last && rows[first].start == start && rows[first].end == end {
            return;
        }
        rows[first] = start..end;
        rows.drain(first + 1..last);
    } else {
        rows.insert(first, start..end);
    }
    if rows.len() > MAX_RANGES {
        *ranges = None;
    }
}
