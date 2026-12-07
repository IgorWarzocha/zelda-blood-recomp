//! A material lends original view effects instead of re-expanding each region.
//! Only overlapping distinct views need an exact union of their region keys.
use super::*;
use crate::TextureEffects;
use std::mem::size_of_val;

struct Segment {
    effects: Arc<TextureEffects>,
    shared: bool,
}
#[derive(Default)]
pub(super) struct Effects {
    segments: smallvec::SmallVec<[Segment; 4]>,
    rows: usize,
    writers: usize,
}
struct Views {
    surface_id: u64,
    first: (TextureView, bool),
    more: smallvec::SmallVec<[(TextureView, bool); 2]>,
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
    groups: smallvec::SmallVec<[Views; 8]>,
    indices: Option<platform::fast_hash::FastHashMap<u64, usize>>,
    views: usize,
}
impl Builder {
    pub fn view(&mut self, view: &TextureView, write: bool) {
        let key = view.surface().identity();
        let existing = match &self.indices {
            Some(map) => map.get(&key).copied(),
            None => self.groups.iter().position(|g| g.surface_id == key),
        };
        if let Some(i) = existing {
            self.views += usize::from(self.groups[i].add(view, write));
            return;
        }
        let idx = self.groups.len();
        self.groups.push(Views {
            surface_id: key,
            first: (view.clone(), write),
            more: smallvec::SmallVec::new(),
        });
        if let Some(map) = &mut self.indices {
            map.insert(key, idx);
        } else if self.groups.len() == 16 {
            let mut map =
                platform::fast_hash::FastHashMap::with_capacity_and_hasher(32, Default::default());
            for (i, g) in self.groups.iter().enumerate() {
                map.insert(g.surface_id, i);
            }
            self.indices = Some(map);
        }
        self.views += 1;
    }
    pub fn finish(self) -> Effects {
        if self.views == 0 {
            return Effects::default();
        }
        let mut segments = smallvec::SmallVec::<[Segment; 4]>::with_capacity(self.views);
        for group in self.groups {
            let merge = group.overlaps();
            let views = std::iter::once(group.first).chain(group.more);
            if merge {
                let mut union = ImageFootprint::default();
                for (view, write) in views {
                    let effects = view.descriptor_effects(write);
                    for a in effects.rows() {
                        union.add(&a.surface, a.region, a.read, a.write, a.overwrite);
                    }
                }
                let effects = Arc::new(TextureEffects::new(union.finish()));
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
        Effects {
            rows: segments.iter().map(|s| s.effects.rows().len()).sum(),
            writers: segments.iter().map(|s| s.effects.writes()).sum(),
            segments,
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
        size_of_val(self.segments.as_slice())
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
}
