//! Keep every outstanding reader and writer until its overlapping successor.
//! Visibility is remembered per destination stage set, never per whole buffer.
use super::{Ranges, Scope, access::barrier};
use crate::allocation::Span;
use ash::vk;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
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

impl Hazards {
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
            let visible = prior
                .visible
                .iter()
                .find(|(stages, _)| *stages == scope.stages)
                .map(|(_, ranges)| ranges);
            let visible_read = !scope.write && visible.is_some_and(|ranges| ranges.covers(a, b));
            // A write discards visibility over every affected byte. Complete
            // read coverage can therefore bypass all writer-scope walks.
            if !visible_read {
                for (writer, ranges) in &prior.writers {
                    ranges.intersections(a, b, |a, b| {
                        let mut missing = |a, b| {
                            source.join(*writer);
                            conflicts.insert(a, b);
                        };
                        if !scope.write
                            && let Some(visible) = visible
                        {
                            visible.gaps(a, b, missing);
                        } else {
                            missing(a, b);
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
