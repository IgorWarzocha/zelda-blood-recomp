use super::*;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
mod groups;

struct Ready {
    geometry: Weak<AliasGeometry>,
    surface: u64,
    bounds: Range<u64>,
    /// Every exact geometry run is currently owned by this Image plane.
    /// Matching contents alone, including a mirror, never proves this.
    /// A foreign read acquisition must revoke this before
    /// admitting its replica, so a retained producer has no stale read aliases.
    producer: bool,
    // Sorted by the original flag allocation. Re-admitting an effect must
    // reuse a surviving subscription rather than reactivate duplicate links.
    readers: Vec<Weak<AtomicU64>>,
}

/// The image already represents these bytes; this does not grant raw authority.
/// Weak geometry identity cannot be recycled while the entry exists.
#[derive(Default)]
pub(super) struct Replicas {
    ready: HashMap<usize, Ready>,
    /// Index each envelope once. A write searches only starts within one
    /// maximum envelope length of its range in each populated size class.
    starts: BTreeMap<u32, BTreeSet<(u64, usize)>>,
    admissions: u64,
    identity: u64,
    membership_slots: usize,
    group_admissions: usize,
}

fn class(r: &Range<u64>) -> u32 {
    (r.end - r.start)
        .saturating_sub(1)
        .checked_ilog2()
        .map_or(0, |v| v + 1)
}

impl Replicas {
    pub(super) fn has(&self, image: &Image) -> bool {
        let k = Arc::as_ptr(&image.geometry) as usize;
        self.ready
            .get(&k)
            .is_some_and(|r| r.surface == image.surface.identity())
    }

    pub(super) fn owns(&self, image: &Image) -> bool {
        self.ready
            .get(&(Arc::as_ptr(&image.geometry) as usize))
            .is_some_and(|r| r.producer && r.surface == image.surface.identity())
    }

    pub(super) fn produced(&mut self, image: &Image) {
        self.admit(image);
        if let Some(ready) = self.ready.get_mut(&(Arc::as_ptr(&image.geometry) as usize))
            && ready.surface == image.surface.identity()
        {
            ready.producer = true;
        }
    }

    pub(super) fn admit(&mut self, image: &Image) {
        let id = Arc::as_ptr(&image.geometry) as usize;
        let std::collections::hash_map::Entry::Vacant(slot) = self.ready.entry(id) else {
            return;
        };
        let span = bounds(image);
        self.starts
            .entry(class(&span))
            .or_default()
            .insert((span.start, id));
        slot.insert(Ready {
            geometry: Arc::downgrade(&image.geometry),
            surface: image.surface.identity(),
            bounds: span,
            producer: false,
            readers: Vec::new(),
        });
        self.admissions += 1;
        if self.admissions >= self.ready.len().max(4096) as u64 {
            self.admissions = 0;
            let expired: Vec<_> = self
                .ready
                .iter()
                .filter_map(|(&id, r)| (r.geometry.strong_count() == 0).then_some(id))
                .collect();
            for id in expired {
                self.remove(id);
            }
        }
    }

    pub(super) fn invalidate(&mut self, range: &Range<u64>, writer: Option<&Image>) {
        self.invalidate_ranges(std::slice::from_ref(range), writer);
    }

    pub(super) fn invalidate_image(&mut self, writer: &Image) {
        self.invalidate_ranges(&writer.geometry.ranges, Some(writer));
    }

    fn invalidate_ranges(&mut self, ranges: &[Range<u64>], writer: Option<&Image>) {
        let Some(first) = ranges.first() else {
            return;
        };
        let envelope = first.start..ranges.last().unwrap().end;
        let mut stale = Vec::new();
        let writing = writer.map(|image| {
            (
                image.surface.identity(),
                Arc::as_ptr(&image.geometry) as usize,
            )
        });
        for (&power, starts) in &self.starts {
            let max = 1u64.checked_shl(power).unwrap_or(u64::MAX);
            let first = envelope.start.saturating_sub(max - 1);
            for &(_, id) in starts.range((first, 0)..(envelope.end, 0)) {
                let r = self.ready.get_mut(&id).unwrap();
                if writing == Some((r.surface, id)) {
                    continue;
                }
                // The envelope only nominates candidates. Exact geometry runs
                // preserve readiness and producer proofs in untouched holes.
                if !overlap(&r.bounds, &envelope) || !touches(r, ranges) {
                    continue;
                }
                if Some(r.surface) != writing.map(|(surface, _)| surface) {
                    stale.push(id);
                } else {
                    r.producer = false;
                }
            }
        }
        for id in stale {
            self.remove(id);
        }
    }

    /// A new representation preserves bytes but ends the no-foreign-replica
    /// proof on intersecting producers, whether or not raw was materialised.
    pub(super) fn represented_elsewhere(&mut self, ranges: &[Range<u64>]) {
        let Some(first) = ranges.first() else {
            return;
        };
        let envelope = first.start..ranges.last().unwrap().end;
        for (&power, starts) in &self.starts {
            let max = 1u64.checked_shl(power).unwrap_or(u64::MAX);
            let first = envelope.start.saturating_sub(max - 1);
            for &(_, id) in starts.range((first, 0)..(envelope.end, 0)) {
                let ready = self.ready.get_mut(&id).unwrap();
                if ready.producer && overlap(&ready.bounds, &envelope) && touches(ready, ranges) {
                    ready.producer = false;
                }
            }
        }
    }

    fn remove(&mut self, id: usize) {
        let removed = self.ready.remove(&id).unwrap();
        self.membership_slots -= removed.readers.capacity();
        for reader in removed.readers.iter().filter_map(Weak::upgrade) {
            let _ = reader.compare_exchange(self.identity, 0, Ordering::Relaxed, Ordering::Relaxed);
        }
        let span = removed.bounds;
        let class = class(&span);
        let starts = self.starts.get_mut(&class).unwrap();
        starts.remove(&(span.start, id));
        if starts.is_empty() {
            self.starts.remove(&class);
        }
    }
}

fn touches(ready: &Ready, ranges: &[Range<u64>]) -> bool {
    ready.geometry.upgrade().is_none_or(|geometry| {
        // One range is the common raw-write case. For sparse transfers, each
        // exact run uses the original geometry's ordered intersection query.
        ranges
            .iter()
            .any(|range| geometry_intersects(&geometry, range))
    })
}

pub(super) fn bounds(image: &Image) -> Range<u64> {
    let r = &image.geometry.ranges;
    r.first().map_or(0, |r| r.start)..r.last().map_or(0, |r| r.end)
}

pub(super) fn intersects(image: &Image, span: &Range<u64>) -> bool {
    geometry_intersects(&image.geometry, span)
}

pub(super) fn geometry_intersects(image: &AliasGeometry, span: &Range<u64>) -> bool {
    let ranges = &image.ranges;
    let i = ranges.partition_point(|r| r.end <= span.start);
    ranges.get(i).is_some_and(|r| r.start < span.end)
}

/// Positive proof over a retained operation's complete potential writer set.
/// A later sampled-material selection may remove writers, never add them.
pub(super) struct WriterProof {
    pub(super) images: Box<[Image]>,
}

impl WriterProof {
    pub(super) fn admit<'a>(
        raw: impl Iterator<Item = nvn::PhysicalAccess> + Clone,
        writers: impl Iterator<Item = &'a Access>,
    ) -> Option<Self> {
        let images = check_writers(
            raw.filter(|r| r.write)
                .map(|r| r.address..r.address + r.size),
            writers,
        )
        .ok()?;
        Some(Self {
            images: images.into_iter().cloned().collect(),
        })
    }
}

pub(super) fn check_writers<'a>(
    raw: impl Iterator<Item = Range<u64>> + Clone,
    writers: impl Iterator<Item = &'a Access>,
) -> Result<Vec<&'a Image>, BootFault> {
    let mut prior: Vec<&Image> = Vec::new();
    for access in writers {
        debug_assert!(access.write);
        let image = &access.image;
        if prior.contains(&image) {
            continue;
        }
        if raw.clone().any(|range| intersects(image, &range)) {
            return Err(unsupported(
                "NVN alias",
                "one native operation writes both image and raw bytes",
            ));
        }
        for &other in &prior {
            if other.surface.identity() != image.surface.identity()
                && overlap(&bounds(image), &bounds(other))
                && other.geometry.ranges.iter().any(|r| intersects(image, r))
            {
                return Err(unsupported(
                    "NVN alias",
                    "one native operation writes two image interpretations",
                ));
            }
        }
        prior.push(image);
    }
    Ok(prior)
}
