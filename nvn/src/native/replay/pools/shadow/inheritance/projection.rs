//! Resolve chronological comparison witnesses before touching image-sized bytes.
use super::super::baseline::Bytes;
use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

struct Part<'a> {
    bytes: &'a [u8],
    shared: Option<(Arc<Vec<u8>>, usize)>,
    baseline: Option<(&'a Bytes, Range<usize>)>,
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
            baseline: self.baseline.as_ref().map(|(owner, source)| {
                (*owner, source.start + range.start..source.start + range.end)
            }),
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
                baseline: None,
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
                baseline: Some((owner, source)),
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

    pub(super) fn materialize(self, base: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
        // Final intervals retain immutable payload identity and coordinates.
        // A dominant inherited image can supply the result directly: validate
        // its holes/overrides, not all selected texels against canonical RAM.
        let mut candidates: HashMap<*const Vec<u8>, (&Arc<Vec<u8>>, usize)> = HashMap::new();
        let mut base_cost = 0;
        for (&start, part) in &self.parts {
            if !std::ptr::eq(&base[start..start + part.bytes.len()], part.value()) {
                base_cost += part.bytes.len();
            }
            if let Some((owner, offset)) = &part.shared
                && *offset == start
                && owner.len() == base.len()
            {
                candidates.entry(Arc::as_ptr(owner)).or_insert((owner, 0)).1 += part.bytes.len();
            }
        }
        let candidate = candidates
            .values()
            .max_by_key(|(_, covered)| *covered)
            .filter(|(_, covered)| base.len() - covered < base_cost)
            .map(|(owner, _)| *owner);
        let selected = candidate.is_some();
        let (mut result, holes) = match candidate {
            Some(owner) => (owner.clone(), Some(base)),
            None => (base, None),
        };
        let origin = candidate.map(|owner| owner.as_slice());
        let mut traffic = Traffic::default();
        let mut at = 0;
        for (&start, part) in &self.parts {
            if selected && at < start {
                overlay(
                    &mut result,
                    origin,
                    at,
                    &holes.as_ref().unwrap()[at..start],
                    &mut traffic,
                );
            }
            overlay(&mut result, origin, start, part.value(), &mut traffic);
            at = start + part.bytes.len();
        }
        if let Some(base) = holes
            && at < base.len()
        {
            overlay(&mut result, origin, at, &base[at..], &mut traffic);
        }
        // All final selected intervals now literally equal these page bytes.
        // Record only value identity, under the Shadow lock, after all COW
        // changes have finished. Every page mutation invalidates it first.
        for (&start, part) in &self.parts {
            if let Some((owner, source)) = &part.baseline {
                owner.remember(source.clone(), &result, start);
            }
        }
        traffic.report(selected);
        result
    }
}

#[derive(Default)]
struct Traffic {
    identity: u64,
    compared: u64,
    copied: u64,
}

fn overlay(
    result: &mut Arc<Vec<u8>>,
    origin: Option<&[u8]>,
    start: usize,
    bytes: &[u8],
    traffic: &mut Traffic,
) {
    let range = start..start + bytes.len();
    // Every destination interval is visited once. A prior COW in another
    // interval cannot invalidate this one's immutable source identity.
    let current = &origin.unwrap_or(result.as_slice())[range.clone()];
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
    fn report(self, selected: bool) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static USES: AtomicU64 = AtomicU64::new(0);
        static SELECTED: AtomicU64 = AtomicU64::new(0);
        static IDENTITY: AtomicU64 = AtomicU64::new(0);
        static COMPARED: AtomicU64 = AtomicU64::new(0);
        static COPIED: AtomicU64 = AtomicU64::new(0);
        SELECTED.fetch_add(u64::from(selected), Relaxed);
        IDENTITY.fetch_add(self.identity, Relaxed);
        COMPARED.fetch_add(self.compared, Relaxed);
        COPIED.fetch_add(self.copied, Relaxed);
        let uses = USES.fetch_add(1, Relaxed) + 1;
        if uses.is_power_of_two() {
            eprintln!(
                "nvn: transfer witness projections uses={uses} inherited_bases={} identity_bytes={} compared_bytes={} copied_bytes={}; final intervals and canonical holes retained, identity is not ownership",
                SELECTED.load(Relaxed),
                IDENTITY.load(Relaxed),
                COMPARED.load(Relaxed),
                COPIED.load(Relaxed)
            );
        }
    }
}
