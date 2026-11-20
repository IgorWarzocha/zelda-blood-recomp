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
}

impl Recipes {
    pub(super) fn source(&mut self, id: usize) -> &mut VecDeque<Entry> {
        if let Some(previous) = self.order.iter().position(|&key| key == id) {
            self.order.remove(previous);
        }
        self.order.push_back(id);
        self.sources.entry(id).or_default()
    }

    pub(super) fn install(&mut self, id: usize, recipe: Entry) {
        // The exact Source Arc retained in every entry makes the source ID
        // non-recyclable for the life of a bucket.
        let entries = self.sources.get_mut(&id).expect("selected recipe source");
        self.entries -= entries.len();
        entries.push_front(recipe);
        entries.truncate(RECIPES_PER_SOURCE);
        self.entries += entries.len();
        while self.entries > RECIPES_PER_STAGE {
            let coldest = self.order.pop_front().expect("recipe retention order");
            self.entries -= self.sources.remove(&coldest).unwrap().len();
        }
    }
}
