//! Resolve chronological comparison witnesses before touching image-sized bytes.
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct Projection<'a> {
    parts: BTreeMap<usize, &'a [u8]>,
}

impl<'a> Projection<'a> {
    pub(super) fn insert(&mut self, range: Range<usize>, bytes: &'a [u8]) {
        assert_eq!(range.len(), bytes.len());
        if range.is_empty() {
            return;
        }
        let first = self
            .parts
            .range(..=range.start)
            .next_back()
            .filter(|(start, bytes)| **start + bytes.len() > range.start)
            .map_or(range.start, |(&start, _)| start);
        let keys: Vec<_> = self
            .parts
            .range(first..range.end)
            .map(|(&start, _)| start)
            .collect();
        for start in keys {
            let old = self.parts.remove(&start).expect("projection interval");
            let end = start + old.len();
            if start < range.start {
                self.parts.insert(start, &old[..range.start - start]);
            }
            if end > range.end {
                self.parts.insert(range.end, &old[range.end - start..]);
            }
        }
        self.parts.insert(range.start, bytes);
    }

    pub(super) fn materialize(self, mut base: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
        // Compare only final selected intervals. Unselected holes retain the
        // original canonical capture; an overwritten witness is never copied.
        for (start, bytes) in self.parts {
            let range = start..start + bytes.len();
            if base[range.clone()] != *bytes {
                Arc::make_mut(&mut base)[range].copy_from_slice(bytes);
            }
        }
        base
    }
}
