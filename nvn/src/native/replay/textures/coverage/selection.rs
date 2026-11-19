//! Reuse immutable unions, not the current image writer's surviving bytes.
use super::{Error, Executor, LayoutKey, Ranges, layout, layout_key, merge};
use std::collections::BTreeMap;
use std::ops::Range;

pub(in crate::native::replay::textures) type Selection = BTreeMap<(u32, u32), Vec<Range<u32>>>;

const SLOTS: usize = 8;
// Bound retained metadata as well as the number of recent selections.
const MAX_PIECES: usize = 1024;
const MAX_RANGES: usize = 65536;

struct Plan {
    layout: LayoutKey,
    selection: Selection,
    ranges: Ranges,
    input_ranges: usize,
    pieces: usize,
}

#[derive(Default)]
pub(in crate::native::replay::textures) struct SelectionPlans {
    recent: Vec<Plan>,
    reused: u64,
    rebuilt: u64,
    oversize: u64,
    skipped_piece_reads: u64,
    skipped_sort_ranges: u64,
}

impl SelectionPlans {
    fn find(&mut self, layout: LayoutKey, selection: &Selection) -> Option<Ranges> {
        let at = self
            .recent
            .iter()
            .rposition(|p| p.layout == layout && &p.selection == selection)?;
        let plan = &self.recent[at];
        let ranges = plan.ranges.clone();
        self.reused += 1;
        self.skipped_piece_reads += plan.pieces as u64;
        self.skipped_sort_ranges += plan.input_ranges as u64;
        // Most recent at the end. No key allocation or cloning on a hit.
        self.recent[at..].rotate_left(1);
        Some(ranges)
    }

    fn insert(
        &mut self,
        layout: LayoutKey,
        selection: &Selection,
        ranges: &Ranges,
        input_ranges: usize,
        pieces: usize,
    ) {
        self.rebuilt += 1;
        if ranges.len() > MAX_RANGES || pieces > MAX_PIECES {
            self.oversize += 1;
            return;
        }
        if self.recent.len() == SLOTS {
            self.recent.remove(0);
        }
        self.recent.push(Plan {
            layout,
            selection: selection.clone(),
            ranges: ranges.clone(),
            input_ranges,
            pieces,
        });
    }

    fn report(&self, reused: bool, command: Option<(u64, u64, usize)>) {
        if (self.rebuilt + self.reused).is_power_of_two() || reused && self.reused.is_power_of_two()
        {
            eprintln!(
                "nvn: selected texture coverage command={command:?} reused={} rebuilt={} oversize={} cached={} skipped_piece_reads={} skipped_sort_ranges={}",
                self.reused,
                self.rebuilt,
                self.oversize,
                self.recent.len(),
                self.skipped_piece_reads,
                self.skipped_sort_ranges,
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn coverage_for_subresources(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        subresources: &Selection,
    ) -> Result<Ranges, Error> {
        if subresources.is_empty() {
            return Ok(Ranges::default());
        }
        if subresources.len() == 1
            && let Some((&(layer, level), slices)) = subresources.first_key_value()
            && let [slice] = slices.as_slice()
        {
            return self
                .texture_coverage(serial, description, layer, level, slice.clone())
                .map(super::Texels::ranges);
        }
        let key = layout_key(description);
        if let Some(ranges) = self.memory.cache.selected_coverage.find(key, subresources) {
            self.memory
                .cache
                .selected_coverage
                .report(true, self.command_cursor);
            return Ok(ranges);
        }
        let mut all = Vec::new();
        let mut pieces = 0;
        // Keep checked footprint construction in the original order, including
        // for selections whose slices overlap. Failed builds never enter reuse.
        for (&(layer, level), slices) in subresources {
            for slice in slices {
                all.extend_from_slice(&self.texture_coverage(
                    serial,
                    description,
                    layer,
                    level,
                    slice.clone(),
                )?);
                pieces += 1;
            }
        }
        let input_ranges = all.len();
        let ranges = merge(all).into();
        let plans = &mut self.memory.cache.selected_coverage;
        plans.insert(key, subresources, &ranges, input_ranges, pieces);
        plans.report(false, self.command_cursor);
        Ok(ranges)
    }
}
