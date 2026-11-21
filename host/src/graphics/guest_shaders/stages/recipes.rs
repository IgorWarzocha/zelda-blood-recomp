//! Retain the stage product across interleaved sources and equivalent binding
//! snapshots. The queue can recreate those snapshots on every list traversal.
use super::Entry;
use std::collections::{HashMap, VecDeque};

const RECIPES_PER_STAGE: usize = 128;
const RECIPES_PER_SOURCE: usize = 8;

#[derive(Default)]
pub(super) struct Recipes {
    sources: HashMap<usize, VecDeque<Entry>>,
    order: VecDeque<usize>,
    entries: usize,
    source_evictions: u64,
    stage_evictions: u64,
}

impl Recipes {
    fn touch(&mut self, id: usize) {
        if let Some(previous) = self.order.iter().position(|&key| key == id) {
            self.order.remove(previous);
        }
        self.order.push_back(id);
    }

    pub(super) fn source(&mut self, id: usize) -> Option<&mut VecDeque<Entry>> {
        if !self.sources.contains_key(&id) {
            return None;
        }
        self.touch(id);
        self.sources.get_mut(&id)
    }

    pub(super) fn retention_totals(&self) -> (usize, u64, u64) {
        (self.entries, self.source_evictions, self.stage_evictions)
    }

    pub(super) fn install(&mut self, id: usize, recipe: Entry) {
        // The exact Source Arc retained in every entry makes the source ID
        // non-recyclable for the life of a bucket.
        self.touch(id);
        let entries = self.sources.entry(id).or_default();
        self.entries -= entries.len();
        entries.push_front(recipe);
        self.source_evictions += entries.len().saturating_sub(RECIPES_PER_SOURCE) as u64;
        entries.truncate(RECIPES_PER_SOURCE);
        self.entries += entries.len();
        while self.entries > RECIPES_PER_STAGE {
            let coldest = self.order.pop_front().expect("recipe retention order");
            let retired = self.sources.remove(&coldest).unwrap().len();
            self.entries -= retired;
            self.stage_evictions += retired as u64;
        }
    }
}
