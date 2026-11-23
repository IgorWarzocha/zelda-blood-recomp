//! A material lends original view effects instead of re-expanding each region.
//! Only overlapping distinct views need an exact union of their region keys.
use super::*;
use crate::TextureEffects;
use std::{
    mem::size_of_val,
    sync::atomic::{AtomicU64, Ordering},
};

static MATERIALS: AtomicU64 = AtomicU64::new(0);
static SEGMENTS: AtomicU64 = AtomicU64::new(0);
static MERGES: AtomicU64 = AtomicU64::new(0);
static MERGE_INPUT_ROWS: AtomicU64 = AtomicU64::new(0);
static MERGE_OUTPUT_ROWS: AtomicU64 = AtomicU64::new(0);

struct Segment {
    effects: Arc<TextureEffects>,
    shared: bool,
}
#[derive(Default)]
pub(super) struct Effects {
    segments: Box<[Segment]>,
    rows: usize,
    writers: usize,
}
struct Views {
    first: (TextureView, bool),
    more: Vec<(TextureView, bool)>,
}
impl Views {
    fn add(&mut self, view: &TextureView, write: bool) -> bool {
        for (old, old_write) in std::iter::once(&mut self.first).chain(&mut self.more) {
            if old.same_view(view) {
                *old_write |= write;
                return false;
            }
        }
        self.more.push((view.clone(), write));
        true
    }
    fn overlaps(&self) -> bool {
        self.more.iter().enumerate().any(|(i, (a, _))| {
            a.effects_overlap(&self.first.0)
                || self.more[i + 1..].iter().any(|(b, _)| a.effects_overlap(b))
        })
    }
}
#[derive(Default)]
pub(super) struct Builder {
    groups: Vec<Views>,
    indices: HashMap<u64, usize>,
    views: usize,
}
impl Builder {
    pub fn view(&mut self, view: &TextureView, write: bool) {
        let key = view.surface().identity();
        if let Some(&i) = self.indices.get(&key) {
            self.views += usize::from(self.groups[i].add(view, write));
        } else {
            self.indices.insert(key, self.groups.len());
            self.groups.push(Views {
                first: (view.clone(), write),
                more: Vec::new(),
            });
            self.views += 1;
        }
    }
    pub fn finish(self) -> Effects {
        let mut segments = Vec::with_capacity(self.views);
        for group in self.groups {
            let merge = group.overlaps();
            let views = std::iter::once(group.first).chain(group.more);
            if merge {
                let mut union = ImageFootprint::default();
                let mut input = 0;
                for (view, write) in views {
                    let effects = view.descriptor_effects(write);
                    input += effects.rows().len();
                    for a in effects.rows() {
                        union.add(&a.surface, a.region, a.read, a.write, a.overwrite);
                    }
                }
                let effects = Arc::new(TextureEffects::new(union.finish()));
                MERGES.fetch_add(1, Ordering::Relaxed);
                MERGE_INPUT_ROWS.fetch_add(input as u64, Ordering::Relaxed);
                MERGE_OUTPUT_ROWS.fetch_add(effects.rows().len() as u64, Ordering::Relaxed);
                segments.push(Segment {
                    effects,
                    shared: false,
                });
            } else {
                segments.extend(views.map(|(view, write)| Segment {
                    effects: view.descriptor_effects(write),
                    shared: true,
                }));
            }
        }
        MATERIALS.fetch_add(1, Ordering::Relaxed);
        SEGMENTS.fetch_add(segments.len() as u64, Ordering::Relaxed);
        Effects {
            rows: segments.iter().map(|s| s.effects.rows().len()).sum(),
            writers: segments.iter().map(|s| s.effects.writes()).sum(),
            segments: segments.into_boxed_slice(),
        }
    }
}
impl Effects {
    /// Specialize only an invocation-qualified, exclusive writer. The same
    /// immutable view can still be used as a preserving writer elsewhere.
    pub(super) fn discard_previous(&mut self, view: &TextureView) -> bool {
        let id = view.surface().identity();
        let mut matching = self.segments.iter_mut().filter(|segment| {
            segment
                .effects
                .rows()
                .iter()
                .any(|row| row.surface.identity() == id)
        });
        let Some(segment) = matching.next() else {
            return false;
        };
        if matching.next().is_some() {
            return false;
        }
        let [row] = segment.effects.rows() else {
            return false;
        };
        if !row.write {
            return false;
        }
        segment.effects = Arc::new(TextureEffects::new(vec![crate::TextureAccess {
            read: false,
            overwrite: true,
            ..row.clone()
        }]));
        segment.shared = false;
        true
    }

    pub fn iter(&self, writes: bool) -> Iter<'_> {
        Iter {
            remaining: if writes { self.writers } else { self.rows },
            segments: self.segments.iter(),
            current: None,
            at: 0,
            writes,
        }
    }
    pub fn private_bytes(&self) -> usize {
        size_of_val(self.segments.as_ref())
            + self
                .segments
                .iter()
                .filter(|s| !s.shared)
                .map(|s| s.effects.retained_metadata_bytes())
                .sum::<usize>()
    }
    pub fn shared(&self) -> impl Iterator<Item = &Arc<TextureEffects>> {
        self.segments
            .iter()
            .filter(|s| s.shared)
            .map(|s| &s.effects)
    }
    pub fn retained_bytes(&self) -> usize {
        self.private_bytes()
            + self
                .shared()
                .map(|s| s.retained_metadata_bytes())
                .sum::<usize>()
    }
    pub fn visit_metadata(&self, visit: &mut (impl FnMut(usize, usize, usize) -> bool + ?Sized)) {
        for segment in &self.segments {
            let value = &segment.effects;
            visit(
                Arc::as_ptr(value) as usize,
                value.retained_metadata_bytes(),
                0,
            );
        }
    }
    pub fn segment_bytes(&self) -> usize {
        size_of_val(self.segments.as_ref())
    }
}

#[derive(Clone)]
pub(super) struct Iter<'a> {
    segments: std::slice::Iter<'a, Segment>,
    current: Option<&'a TextureEffects>,
    at: usize,
    remaining: usize,
    writes: bool,
}
impl<'a> Iterator for Iter<'a> {
    type Item = &'a TextureAccess;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(current) = self.current {
                let len = if self.writes {
                    current.writes()
                } else {
                    current.rows().len()
                };
                if self.at < len {
                    let at = self.at;
                    self.at += 1;
                    self.remaining -= 1;
                    return Some(if self.writes {
                        current.writer(at)
                    } else {
                        &current.rows()[at]
                    });
                }
            }
            self.current = Some(&self.segments.next()?.effects);
            self.at = 0;
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for Iter<'_> {}

impl DescriptorMaterial {
    /// Retain original effect allocation identities through downstream geometry conversion.
    pub fn texture_effects(&self) -> impl Iterator<Item = &Arc<TextureEffects>> {
        self.0
            .textures
            .segments
            .iter()
            .map(|segment| &segment.effects)
            .chain(
                self.0
                    .arrays
                    .iter()
                    .flat_map(|array| array.effects().segments.iter().map(|s| &s.effects)),
            )
    }
    pub fn shared_texture_effects(&self) -> impl Iterator<Item = &Arc<TextureEffects>> {
        self.0.textures.shared()
    }
    pub fn texture_effect_totals() -> [u64; 9] {
        let [builds, lends, built_rows, lent_rows] = TextureEffects::totals();
        [
            builds,
            lends,
            built_rows,
            lent_rows,
            MATERIALS.load(Ordering::Relaxed),
            SEGMENTS.load(Ordering::Relaxed),
            MERGES.load(Ordering::Relaxed),
            MERGE_INPUT_ROWS.load(Ordering::Relaxed),
            MERGE_OUTPUT_ROWS.load(Ordering::Relaxed),
        ]
    }
}
