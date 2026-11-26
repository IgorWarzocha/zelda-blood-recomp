//! One physical stage image. Fixed private operands share a compact prefix.
//! A source with arbitrary indices retains one directly indexable dense extent.
use super::{CBUF_COUNT, ConstantUse, PrivateBankLayout, ProgramInfo, ROOT_WORDS, Stage};
use std::{mem::size_of_val, ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OperandRange {
    pub logical: usize,
    pub root: usize,
    pub bytes: usize,
}

#[derive(Debug, Eq, PartialEq)]
struct Bank {
    slot: usize,
    extent: usize,
    dense: bool,
    ranges: Box<[OperandRange]>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct OperandLayout {
    banks: Box<[Bank]>,
    bytes: usize,
}

impl OperandLayout {
    pub(crate) fn new(
        info: ProgramInfo,
        uses: &[ConstantUse],
        reads: &[Option<Arc<[Range<u32>]>>; CBUF_COUNT],
    ) -> Self {
        let mut bytes = ROOT_WORDS * 4;
        let mut banks = Vec::new();
        for dense in [false, true] {
            for used in uses {
                let slot = usize::from(used.bank);
                let fixed = reads[slot].as_deref().filter(|_| !used.indexed);
                if dense != fixed.is_none() {
                    continue;
                }
                let Some(fields) = PrivateBankLayout::new(info, slot) else {
                    continue;
                };
                let extent = fields.len();
                let mut ranges = Vec::<OperandRange>::new();
                if let Some(fixed) = fixed {
                    let patches: &[Range<usize>] = match (slot, info.stage) {
                        (0, Stage::Compute) => &[4..16],
                        (0, _) => &[0x644..0x648, 0x8e0..0x8f4],
                        _ => &[],
                    };
                    for input in fixed {
                        let mut start = input.start as usize;
                        let mut end = (input.end as usize).min(extent);
                        if start >= end {
                            continue;
                        }
                        for patch in patches {
                            if start < patch.end && patch.start < end {
                                start = start.min(patch.start);
                                end = end.max(patch.end);
                            }
                        }
                        if let Some(last) = ranges.last_mut()
                            && start <= last.logical + last.bytes
                        {
                            let extra = end.saturating_sub(last.logical + last.bytes);
                            last.bytes += extra;
                            bytes += extra;
                        } else {
                            ranges.push(OperandRange {
                                logical: start,
                                root: bytes,
                                bytes: end - start,
                            });
                            bytes += end - start;
                        }
                    }
                } else {
                    bytes = bytes.next_multiple_of(16);
                    ranges.push(OperandRange {
                        logical: 0,
                        root: bytes,
                        bytes: extent,
                    });
                    bytes += extent;
                }
                banks.push(Bank {
                    slot,
                    extent,
                    dense,
                    ranges: ranges.into(),
                });
            }
        }
        Self {
            banks: banks.into(),
            bytes,
        }
    }

    pub fn words(&self) -> usize {
        self.bytes / 4
    }
    pub fn ranges(&self, slot: usize) -> &[OperandRange] {
        self.bank(slot).map_or(&[], |b| b.ranges.as_ref())
    }
    pub fn dense_offset(&self, slot: usize) -> Option<usize> {
        self.bank(slot)
            .filter(|b| b.dense)
            .map(|b| b.ranges[0].root)
    }
    pub fn location(&self, slot: usize, byte: usize, bytes: usize) -> Option<usize> {
        let end = byte.checked_add(bytes)?;
        let ranges = self.ranges(slot);
        let range = ranges.get(ranges.partition_point(|r| r.logical + r.bytes <= byte))?;
        (range.logical <= byte && end <= range.logical + range.bytes)
            .then(|| range.root + (byte - range.logical))
    }
    pub(crate) fn packed_extent(&self, slot: usize) -> Option<usize> {
        self.bank(slot).filter(|b| !b.dense).map(|b| b.extent)
    }
    fn bank(&self, slot: usize) -> Option<&Bank> {
        self.banks.iter().find(|b| b.slot == slot)
    }
    pub(crate) fn retained_bytes(&self) -> usize {
        size_of_val(self)
            + size_of_val(self.banks.as_ref())
            + self
                .banks
                .iter()
                .map(|b| size_of_val(b.ranges.as_ref()))
                .sum::<usize>()
    }
}
