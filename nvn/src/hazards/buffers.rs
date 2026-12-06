//! Keep every outstanding reader and writer until its overlapping successor.
//! Visibility is remembered per destination stage set, never per whole buffer.
use super::{Ranges, Scope, access::barrier};
use crate::allocation::Span;
use ash::vk;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::ops::{Deref, DerefMut};
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Default)]
struct HandleHasher(u64);
impl Hasher for HandleHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks_exact(8) {
            let v = u64::from_ne_bytes(chunk.try_into().unwrap());
            self.0 = (self.0 ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

#[inline]
fn get_or_insert<K: PartialEq>(
    rows: &mut smallvec::SmallVec<[(K, Ranges); 2]>,
    key: K,
) -> &mut Ranges {
    if let Some(pos) = rows.iter().position(|(k, _)| *k == key) {
        &mut rows[pos].1
    } else {
        rows.push((key, Ranges::default()));
        &mut rows.last_mut().unwrap().1
    }
}

#[inline]
fn discard_ranges<K>(rows: &mut smallvec::SmallVec<[(K, Ranges); 2]>, a: u64, b: u64) {
    let mut i = 0;
    while i < rows.len() {
        rows[i].1.remove(a, b);
        if rows[i].1.is_empty() {
            rows.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

#[derive(Default)]
struct Buffer {
    writers: smallvec::SmallVec<[(Scope, Ranges); 2]>,
    readers: smallvec::SmallVec<[(Scope, Ranges); 2]>,
    visible: smallvec::SmallVec<[(P, Ranges); 2]>,
}

impl Buffer {
    fn discard(&mut self, a: u64, b: u64) {
        discard_ranges(&mut self.writers, a, b);
        discard_ranges(&mut self.readers, a, b);
        discard_ranges(&mut self.visible, a, b);
    }
}

#[derive(Default)]
pub(crate) struct Hazards(HashMap<vk::Buffer, Buffer, BuildHasherDefault<HandleHasher>>);

thread_local! {
    static TLS_HAZARDS: RefCell<Option<Hazards>> = const { RefCell::new(None) };
}

pub(crate) struct ScratchHazards(Option<Hazards>);

impl Deref for ScratchHazards {
    type Target = Hazards;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().unwrap()
    }
}

impl DerefMut for ScratchHazards {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().unwrap()
    }
}

impl Drop for ScratchHazards {
    fn drop(&mut self) {
        if let Some(mut h) = self.0.take() {
            h.clear();
            let _ = TLS_HAZARDS.try_with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    if slot.is_none() {
                        *slot = Some(h);
                    }
                }
            });
        }
    }
}

impl Hazards {
    pub(crate) fn scratch() -> ScratchHazards {
        let existing = TLS_HAZARDS
            .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
            .ok()
            .flatten();
        ScratchHazards(Some(existing.unwrap_or_default()))
    }

    pub(crate) fn has_writers(&self) -> bool {
        self.0.values().any(|b| !b.writers.is_empty())
    }
    pub(crate) fn access(
        &mut self,
        visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) -> Vec<vk::BufferMemoryBarrier2<'static>> {
        self.access_inner::<false>(visit)
    }

    /// No current buffer writer can depend on the readers admitted in this
    /// visit. Publish their visibility and reader history together.
    pub(crate) fn read_only(
        &mut self,
        visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) -> Vec<vk::BufferMemoryBarrier2<'static>> {
        self.access_inner::<true>(visit)
    }

    fn access_inner<const READ_ONLY: bool>(
        &mut self,
        mut visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) -> Vec<vk::BufferMemoryBarrier2<'static>> {
        let mut barriers = Vec::new();
        visit(&mut |span, scope| {
            debug_assert!(!READ_ONLY || !scope.write);
            if span.len == 0 {
                return;
            }
            let prior = self.0.entry(span.buffer.handle).or_default();
            let (a, b) = (span.offset, span.offset + span.len);
            let mut source = Scope::default();
            let mut conflicts = Ranges::default();
            let mut visible_supersets: smallvec::SmallVec<[usize; 4]> = smallvec::SmallVec::new();
            let mut visible_read = false;
            if !scope.write {
                for (idx, (stages, ranges)) in prior.visible.iter().enumerate() {
                    if stages.contains(scope.stages) {
                        if ranges.covers(a, b) {
                            visible_read = true;
                            break;
                        }
                        visible_supersets.push(idx);
                    }
                }
            }
            // A write discards visibility over every affected byte. Complete
            // read coverage can therefore bypass all writer-scope walks.
            if !visible_read {
                let mut uncovered: smallvec::SmallVec<[(u64, u64); 4]> = smallvec::SmallVec::new();
                let mut next_uncovered: smallvec::SmallVec<[(u64, u64); 4]> =
                    smallvec::SmallVec::new();
                for (writer, ranges) in &prior.writers {
                    ranges.intersections(a, b, |ia, ib| {
                        if scope.write || visible_supersets.is_empty() {
                            source.join(*writer);
                            conflicts.insert(ia, ib);
                        } else if visible_supersets.len() == 1 {
                            prior.visible[visible_supersets[0]]
                                .1
                                .gaps(ia, ib, |ga, gb| {
                                    source.join(*writer);
                                    conflicts.insert(ga, gb);
                                });
                        } else {
                            uncovered.clear();
                            uncovered.push((ia, ib));
                            for &vi in &visible_supersets {
                                next_uncovered.clear();
                                let vis = &prior.visible[vi].1;
                                for &(ua, ub) in &uncovered {
                                    vis.gaps(ua, ub, |ga, gb| next_uncovered.push((ga, gb)));
                                }
                                std::mem::swap(&mut uncovered, &mut next_uncovered);
                                if uncovered.is_empty() {
                                    break;
                                }
                            }
                            for &(ga, gb) in &uncovered {
                                source.join(*writer);
                                conflicts.insert(ga, gb);
                            }
                        }
                    });
                }
            }
            if scope.write {
                for (reader, ranges) in &prior.readers {
                    ranges.intersections(a, b, |a, b| {
                        source.join(*reader);
                        conflicts.insert(a, b);
                    });
                }
            }
            let destination = if scope.write {
                scope
            } else {
                // Publish all reads at these stages. Keeping only the actual
                // stages avoids inventing cross-stage visibility on a later use.
                Scope::new(scope.stages, A::MEMORY_READ, false)
            };
            barriers.extend(
                conflicts
                    .into_iter()
                    .map(|(a, b)| barrier(span.buffer.handle, a, b, source, destination)),
            );
            // Every returned read barrier publishes all reads at these exact
            // stages. Overlapping rows can borrow that same pending barrier.
            if !scope.write && !visible_read && !prior.writers.is_empty() {
                get_or_insert(&mut prior.visible, scope.stages).insert(a, b);
            }
            if READ_ONLY {
                get_or_insert(&mut prior.readers, scope).insert(a, b);
            }
        });
        if READ_ONLY {
            return barriers;
        }
        // Clear old history and visibility for the complete current write set.
        // No current writer may discard another current writer or read scope.
        visit(&mut |span, scope| {
            if scope.write && span.len != 0 {
                self.0
                    .get_mut(&span.buffer.handle)
                    .unwrap()
                    .discard(span.offset, span.offset + span.len);
            }
        });
        visit(&mut |span, scope| {
            if span.len != 0 {
                let prior = self.0.get_mut(&span.buffer.handle).unwrap();
                let ranges = if scope.write {
                    &mut prior.writers
                } else {
                    &mut prior.readers
                };
                get_or_insert(ranges, scope).insert(span.offset, span.offset + span.len);
            }
        });
        barriers
    }

    /// An original helper already emitted the acquire for this exact read.
    pub(crate) fn acquired_read(&mut self, span: &Span, scope: Scope) {
        debug_assert!(!scope.write);
        let prior = self.0.entry(span.buffer.handle).or_default();
        let (a, b) = (span.offset, span.offset + span.len);
        if !prior.writers.is_empty() {
            get_or_insert(&mut prior.visible, scope.stages).insert(a, b);
        }
        get_or_insert(&mut prior.readers, scope).insert(a, b);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}
