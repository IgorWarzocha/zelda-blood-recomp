//! Separate logical selection inputs from emitted native memory consumers.
use std::collections::BTreeMap;

use crate::{
    interface::{CBUF_COUNT, ConstantUse},
    program::Stage,
};

pub(crate) const FIRST_INSTANCE_BYTE: u32 = 0x644;

pub(super) struct Banks {
    stage: Stage,
    logical: BTreeMap<u8, ConstantUse>,
    native: BTreeMap<u8, ConstantUse>,
    first_instance_constant: bool,
    compute_group_reads: u8,
}

impl Banks {
    pub(super) fn new(stage: Stage) -> Self {
        Self {
            stage,
            logical: BTreeMap::new(),
            native: BTreeMap::new(),
            first_instance_constant: false,
            compute_group_reads: 0,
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
        // C0[4..16] mirrors the original dispatch dimensions. Indexed and
        // unbounded accesses cannot exclude any of these three words.
        if self.stage == Stage::Compute && bank == 0 {
            if indexed || bytes == 0 {
                self.compute_group_reads = 0b111;
            } else {
                for axis in 0..3 {
                    let start = 4 + axis * 4;
                    if byte < start + 4 && byte.saturating_add(bytes) > start {
                        self.compute_group_reads |= 1 << axis;
                    }
                }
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

    pub(super) fn finish(self) -> (Vec<ConstantUse>, Vec<ConstantUse>, bool, u8) {
        (
            self.logical.into_values().collect(),
            self.native.into_values().collect(),
            self.first_instance_constant,
            self.compute_group_reads,
        )
    }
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
