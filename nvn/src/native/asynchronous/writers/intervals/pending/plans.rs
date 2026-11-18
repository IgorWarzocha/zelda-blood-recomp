use super::super::super::suffix::{WriteIndex, WriteSuffix};
use super::Range;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Plans(Vec<Plan>);

struct Plan {
    index: Arc<WriteIndex>,
    live: u64,
    // Out-of-order cursors are legal here. Sort by cursor offset, not epoch.
    // Prefix masks select every eligible slot without walking epoch records.
    prefixes: Vec<(usize, u64)>,
}

impl Plans {
    pub(super) fn add(&mut self, slot: u32, suffix: &WriteSuffix) {
        let index = suffix.index();
        let plan = if let Some(i) = self.0.iter().position(|p| Arc::ptr_eq(&p.index, index)) {
            &mut self.0[i]
        } else {
            self.0.push(Plan {
                index: index.clone(),
                live: 0,
                prefixes: Vec::new(),
            });
            self.0.last_mut().unwrap()
        };
        let bit = 1 << slot;
        let offset = suffix.offset();
        let prefixes = &mut plan.prefixes;
        let i = if prefixes.last().is_none_or(|&(last, _)| last <= offset) {
            prefixes.len()
        } else {
            prefixes.partition_point(|&(old, _)| old <= offset)
        };
        let prior = i.checked_sub(1).map_or(0, |idx| prefixes[idx].1);
        prefixes.insert(i, (offset, prior | bit));
        for (_, prefix) in &mut prefixes[i + 1..] {
            *prefix |= bit;
        }
        plan.live |= bit;
    }

    pub(super) fn remove(&mut self, slots: u64) {
        self.0.retain_mut(|plan| {
            plan.live &= !slots;
            plan.live != 0
        });
    }

    pub(super) fn candidates<'a>(
        &'a self,
        range: Range,
        allowed: u64,
        witnesses: &mut Witnesses<'a>,
    ) -> u64 {
        let mut slots = 0;
        for plan in &self.0 {
            let eligible = plan.live & allowed;
            if eligible == 0 {
                continue;
            }
            // Any byte with a witness above the cursor suffices. Slots
            // still consult their own publication cuts after this match.
            let witness = witnesses.lookup(&plan.index, range);
            if witness <= plan.prefixes[0].0 {
                continue;
            }
            let (last, all) = *plan.prefixes.last().unwrap();
            let before = if last < witness {
                all
            } else {
                let i = plan
                    .prefixes
                    .partition_point(|&(offset, _)| offset < witness);
                plan.prefixes[i - 1].1
            };
            slots |= before & eligible;
        }
        slots
    }
}

#[derive(Default)]
pub(super) struct Witnesses<'a> {
    // A long replay often occupies adjacent bands; cache only within one
    // queried range under the immutable ledger borrow.
    recent: Option<(&'a WriteIndex, usize)>,
    pub(super) searches: u64,
    pub(super) reused: u64,
}

impl<'a> Witnesses<'a> {
    pub(super) fn next_range(&mut self) {
        self.recent = None;
    }

    fn lookup(&mut self, index: &'a WriteIndex, range: Range) -> usize {
        if let Some((prev, witness)) = self.recent
            && std::ptr::eq(prev, index)
        {
            self.reused += 1;
            return witness;
        }
        let witness = index.latest_witness(range);
        self.recent = Some((index, witness));
        self.searches += 1;
        witness
    }
}
