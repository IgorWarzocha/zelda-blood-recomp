//! Resolve chronological comparison witnesses before touching image-sized bytes.
use super::super::baseline::Bytes;
use std::{collections::BTreeMap, ops::Range, sync::Arc};

struct Part<'a> {
    bytes: &'a [u8],
    shared: Option<(Arc<Vec<u8>>, usize)>,
}

impl<'a> Part<'a> {
    fn value(&self) -> &[u8] {
        match &self.shared {
            Some((source, offset)) => &source[*offset..*offset + self.bytes.len()],
            None => self.bytes,
        }
    }

    fn slice(&self, range: Range<usize>) -> Self {
        Self {
            bytes: &self.bytes[range.clone()],
            shared: self
                .shared
                .as_ref()
                .map(|(owner, offset)| (owner.clone(), offset + range.start)),
        }
    }
}

#[derive(Default)]
pub(super) struct Projection<'a> {
    parts: BTreeMap<usize, Part<'a>>,
}

impl<'a> Projection<'a> {
    pub(super) fn insert_shared(
        &mut self,
        range: Range<usize>,
        owner: &'a Arc<Vec<u8>>,
        offset: usize,
    ) {
        let bytes = &owner[offset..offset + range.len()];
        self.insert_part(
            range,
            Part {
                bytes,
                shared: Some((owner.clone(), offset)),
            },
        );
    }

    pub(super) fn insert_baseline(
        &mut self,
        range: Range<usize>,
        owner: &'a Bytes,
        source: Range<usize>,
    ) {
        let bytes = &owner[source.clone()];
        self.insert_part(
            range,
            Part {
                bytes,
                shared: owner.shared(&source),
            },
        );
    }

    fn insert_part(&mut self, range: Range<usize>, part: Part<'a>) {
        assert_eq!(range.len(), part.bytes.len());
        if range.is_empty() {
            return;
        }
        let first = self
            .parts
            .range(..=range.start)
            .next_back()
            .filter(|(start, part)| **start + part.bytes.len() > range.start)
            .map_or(range.start, |(&start, _)| start);
        let keys: Vec<_> = self
            .parts
            .range(first..range.end)
            .map(|(&start, _)| start)
            .collect();
        for start in keys {
            let old = self.parts.remove(&start).expect("projection interval");
            let end = start + old.bytes.len();
            if start < range.start {
                self.parts.insert(start, old.slice(0..range.start - start));
            }
            if end > range.end {
                self.parts
                    .insert(range.end, old.slice(range.end - start..old.bytes.len()));
            }
        }
        self.parts.insert(range.start, part);
    }

    pub(super) fn materialize(self, mut base: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
        let mut traffic = Traffic::default();
        for (&start, part) in &self.parts {
            // Final destinations are disjoint. Earlier COW changes elsewhere
            // cannot change this interval's original canonical input value.
            overlay(&mut base, start, part.value(), &mut traffic);
        }
        traffic.report();
        base
    }
}

#[derive(Default)]
struct Traffic {
    identity: u64,
    compared: u64,
    copied: u64,
}

fn overlay(result: &mut Arc<Vec<u8>>, start: usize, bytes: &[u8], traffic: &mut Traffic) {
    let range = start..start + bytes.len();
    let current = &result[range.clone()];
    if std::ptr::eq(current, bytes) {
        traffic.identity += bytes.len() as u64;
    } else {
        traffic.compared += bytes.len() as u64;
        if current != bytes {
            Arc::make_mut(result)[range].copy_from_slice(bytes);
            traffic.copied += bytes.len() as u64;
        }
    }
}

impl Traffic {
    fn report(self) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static USES: AtomicU64 = AtomicU64::new(0);
        static IDENTITY: AtomicU64 = AtomicU64::new(0);
        static COMPARED: AtomicU64 = AtomicU64::new(0);
        static COPIED: AtomicU64 = AtomicU64::new(0);
        IDENTITY.fetch_add(self.identity, Relaxed);
        COMPARED.fetch_add(self.compared, Relaxed);
        COPIED.fetch_add(self.copied, Relaxed);
        let uses = USES.fetch_add(1, Relaxed) + 1;
        if uses.is_power_of_two() {
            eprintln!(
                "nvn: transfer witness projections uses={uses} identity_bytes={} compared_bytes={} copied_bytes={}; final intervals and canonical holes retained, identity is not ownership",
                IDENTITY.load(Relaxed),
                COMPARED.load(Relaxed),
                COPIED.load(Relaxed)
            );
        }
    }
}
