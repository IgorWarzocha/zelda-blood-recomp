//! Retain matrix SSA within a legal-entry region and publish architectural GPRs.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Accumulator {
    pub value: u32,
    pub dest: [u8; 2],
}

impl Accumulator {
    fn registers(self) -> impl Iterator<Item = u8> {
        self.dest
            .into_iter()
            .filter(|&r| r != 255)
            .flat_map(|r| r..r + 2)
    }
}

fn same_scratch_slots(export: &[Accumulator], current: &[u32]) -> bool {
    export.len() <= current.len()
        && export
            .iter()
            .zip(current)
            .all(|(value, &id)| value.value == id)
}

impl Gen {
    pub(in crate::emit) fn native_cooperative_hmma_region(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        start: usize,
        available: usize,
    ) -> Result<usize, Error> {
        let Some(state) = self.native.as_ref().and_then(|n| n.matrix) else {
            return Ok(0);
        };
        // Keep original legal-entry and shared-memory boundaries. A matrix
        // accumulator can survive unrelated scalar work and guest-memory loads,
        // but no control edge or unknown register effect is crossed.
        let mut count = 0;
        for site in start..start + available {
            if self.shared_branch_barrier.contains(&site)
                || (site != start && self.shared_load_barrier.contains(&site))
            {
                break;
            }
            if depth(guest.words[site]).is_some() {
                count = site + 1 - start;
            } else if effects::instruction(&instructions[site]).is_none() {
                break;
            }
        }
        if count == 0 {
            return Ok(0);
        }
        let words = &guest.words[start..start + count];
        let groups = state.groups;
        let mut layouts = vec![self.native_matrix_layout(groups, 0)];
        let mut bank = 0;
        let mut live: Vec<Accumulator> = Vec::new();
        let mut cursor = 0;
        let mut scratch_reusable = true;
        let mut current = Vec::new();
        let mut previous: Option<operands::Operands> = None;
        while cursor < count {
            if depth(words[cursor]).is_none() {
                let site = start + cursor;
                let effect = effects::instruction(&instructions[site]).unwrap();
                if let Some(operands) = &mut previous {
                    operands.invalidate(&effect.writes);
                }
                let capture =
                    effect.faults && self.native.as_ref().unwrap().fault_capture.is_some();
                let mut export = Vec::new();
                live.retain(|value| {
                    let read = capture || value.registers().any(|r| effect.reads.contains(&r));
                    let written = value.registers().any(|r| effect.writes.contains(&r));
                    if read
                        || (written
                            && (!effect.unconditional
                                || !value.registers().all(|r| effect.writes.contains(&r))))
                    {
                        export.push(*value);
                    }
                    !read && !written
                });
                if !export.is_empty() {
                    if !scratch_reusable && !same_scratch_slots(&export, &current) {
                        self.native_matrix_barrier();
                    }
                    self.native_matrix_export(&export, &layouts[bank]);
                    scratch_reusable = true;
                }
                let native = self.native.as_mut().unwrap();
                native.site = site as u32 * 16;
                native.instruction = Some(words[cursor]);
                self.inst(guest.stage, &instructions[site])?;
                cursor += 1;
                continue;
            }
            let remaining = &words[cursor..];
            let batch = if groups == 2 && remaining.len() >= 4 && quartet(&remaining[..4]).is_some()
            {
                4
            } else if remaining.len() >= 2 && compatible(remaining[0], remaining[1]).is_some() {
                2
            } else {
                1
            };
            let batch = &remaining[..batch];
            let depth = depth(batch[0]).unwrap();
            let initial: Vec<Option<u32>> = batch
                .chunks(2)
                .map(|pair| {
                    let source = std::array::from_fn(|lane| {
                        pair.get(lane).map_or(255, |word| word.bits(64, 8) as u8)
                    });
                    live.iter()
                        .find(|value| value.dest == source)
                        .map(|value| value.value)
                })
                .collect();
            let mut operands = operands::Operands::new(batch, depth);
            if let Some(previous) = &previous {
                operands.reuse(previous);
            }
            let mut reads: BTreeSet<_> = operands.registers().collect();
            for (index, word) in batch.iter().enumerate() {
                let c = word.bits(64, 8) as u8;
                if initial[index / 2].is_none() && c != 255 {
                    reads.extend(c..c + 2);
                }
            }
            let writes: BTreeSet<_> = batch
                .iter()
                .flat_map(|word| {
                    let d = word.bits(16, 8) as u8;
                    d..d + 2
                })
                .collect();
            let mut export = Vec::new();
            live.retain(|value| {
                let read = value.registers().any(|r| reads.contains(&r));
                let written = value.registers().any(|r| writes.contains(&r));
                if read || (written && !value.registers().all(|r| writes.contains(&r))) {
                    export.push(*value);
                }
                !read && !written
            });
            if !export.is_empty() {
                if !scratch_reusable && !same_scratch_slots(&export, &current) {
                    // An older fragment or a changed C slot has no dependence
                    // on the latest batch's load from the overwritten scratch.
                    self.native_matrix_barrier();
                }
                self.native_matrix_export(&export, &layouts[bank]);
                scratch_reusable = true;
            }
            if !scratch_reusable {
                if state.banks == 2 {
                    // Stage into the other bank. The previous batch's
                    // publication barrier already retired this bank's reads.
                    bank ^= 1;
                    if bank == layouts.len() {
                        layouts.push(self.native_matrix_layout(groups, bank));
                    }
                } else {
                    // Retaining C in SSA does not order other lanes' reads.
                    self.native_matrix_barrier();
                }
            }
            let values = self.native_matrix_batch(batch, &initial, &layouts[bank], &mut operands);
            operands.invalidate(&writes);
            previous = Some(operands);
            current = values.iter().map(|value| value.value).collect();
            live.extend(values);
            scratch_reusable = false;
            cursor += batch.len();
        }
        if !same_scratch_slots(&live, &current) {
            self.native_matrix_barrier();
        }
        self.native_matrix_export(&live, &layouts[bank]);
        Ok(count)
    }
}

// Adjacent independent N=8 outputs share the two halves of one host N=16 tile.
fn overlaps(start: u32, count: u32, other: u32, other_count: u32) -> bool {
    start < other + other_count && other < start + count
}

fn compatible(first: Word, second: Word) -> Option<u8> {
    let depth = depth(first)?;
    if super::depth(second)? != depth || first.bits(24, 8) != second.bits(24, 8) {
        return None;
    }
    let dest = first.bits(16, 8);
    let next = second.bits(16, 8);
    let a = second.bits(24, 8);
    let b = second.bits(32, 8);
    let c = second.bits(64, 8);
    // The second guest instruction must see the same sources before and after
    // the first destination write. WAR aliases are safe: all sources are read
    // before either destination is exported from the shared tile.
    if overlaps(dest, 2, next, 2)
        || overlaps(dest, 2, a, u32::from(depth / 4))
        || overlaps(dest, 2, b, u32::from(depth / 8))
        || (c != 255 && overlaps(dest, 2, c, 2))
    {
        return None;
    }
    Some(depth)
}

pub(super) fn quartet(words: &[Word]) -> Option<u8> {
    let words: &[Word; 4] = words.try_into().ok()?;
    let depth = depth(words[0])?;
    for later in 1..4 {
        for earlier in 0..later {
            compatible(words[earlier], words[later])?;
        }
    }
    Some(depth)
}
