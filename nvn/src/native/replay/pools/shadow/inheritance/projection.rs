//! Resolve chronological comparison witnesses before touching image-sized bytes.
use super::super::baseline::Bytes;
use crate::native::virtual_pool::CanonicalWitness;
use std::{collections::BTreeMap, ops::Range, sync::Arc};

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

    pub(super) fn materialize(
        self,
        mut base: Arc<Vec<u8>>,
        witness: Option<CanonicalWitness>,
    ) -> (Arc<Vec<u8>>, Option<CanonicalWitness>) {
        // Page-value equality survives immutable payload eviction. Its key is
        // the exact lock-coupled canonical capture, not an Arc address or GPU
        // epoch. Page mutation invalidates the other half of this equality.
        let mut traffic = Traffic::default();
        let mut unchanged = true;
        for (&start, part) in &self.parts {
            if let (Some(value), Some((owner, source))) = (witness, &part.baseline)
                && owner.equals_canonical(source, value, start)
            {
                traffic.versioned += part.bytes.len() as u64;
                continue;
            }
            // Final destinations are disjoint. Earlier COW changes elsewhere
            // cannot change this interval's original canonical input value.
            let equal = overlay(&mut base, start, part.value(), &mut traffic);
            unchanged &= equal;
            if equal && let (Some(value), Some((owner, source))) = (witness, &part.baseline) {
                owner.remember_canonical(source.clone(), value, start);
            }
        }
        traffic.report();
        // G may use E's canonical witness only if every final E interval still
        // equals that capture. A changed E never freshens G's source proof.
        (base, witness.filter(|_| unchanged))
    }
}

#[derive(Default)]
struct Traffic {
    versioned: u64,
    identity: u64,
    compared: u64,
    copied: u64,
}

fn overlay(result: &mut Arc<Vec<u8>>, start: usize, bytes: &[u8], traffic: &mut Traffic) -> bool {
    let range = start..start + bytes.len();
    let current = &result[range.clone()];
    if std::ptr::eq(current, bytes) {
        traffic.identity += bytes.len() as u64;
        true
    } else {
        traffic.compared += bytes.len() as u64;
        if current != bytes {
            Arc::make_mut(result)[range].copy_from_slice(bytes);
            traffic.copied += bytes.len() as u64;
            false
        } else {
            true
        }
    }
}

impl Traffic {
    fn report(self) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static USES: AtomicU64 = AtomicU64::new(0);
        static VERSIONED: AtomicU64 = AtomicU64::new(0);
        static IDENTITY: AtomicU64 = AtomicU64::new(0);
        static COMPARED: AtomicU64 = AtomicU64::new(0);
        static COPIED: AtomicU64 = AtomicU64::new(0);
        VERSIONED.fetch_add(self.versioned, Relaxed);
        IDENTITY.fetch_add(self.identity, Relaxed);
        COMPARED.fetch_add(self.compared, Relaxed);
        COPIED.fetch_add(self.copied, Relaxed);
        let uses = USES.fetch_add(1, Relaxed) + 1;
        if uses.is_power_of_two() {
            eprintln!(
                "nvn: transfer witness projections uses={uses} page_version_bytes={} identity_bytes={} compared_bytes={} copied_bytes={}; final intervals and canonical holes retained, identity is not ownership",
                VERSIONED.load(Relaxed),
                IDENTITY.load(Relaxed),
                COMPARED.load(Relaxed),
                COPIED.load(Relaxed)
            );
        }
    }
}
