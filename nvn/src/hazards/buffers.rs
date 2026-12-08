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
pub(crate) struct Hazards {
    buffers: HashMap<vk::Buffer, Buffer, BuildHasherDefault<HandleHasher>>,
    has_writers: bool,
    read_only_stream: bool,
}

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

pub(crate) type BufferBarriers = smallvec::SmallVec<[vk::BufferMemoryBarrier2<'static>; 4]>;

impl Hazards {
    pub(crate) fn scratch() -> ScratchHazards {
        let existing = TLS_HAZARDS
            .try_with(|cell| cell.try_borrow_mut().ok().and_then(|mut slot| slot.take()))
            .ok()
            .flatten();
        ScratchHazards(Some(existing.unwrap_or_default()))
    }

    #[inline]
    pub(crate) fn has_writers(&self) -> bool {
        self.has_writers
    }

    #[inline]
    pub(crate) fn set_read_only_stream(&mut self, read_only: bool) {
        self.read_only_stream = read_only;
    }

    #[inline]
    pub(crate) fn is_read_only_stream(&self) -> bool {
        self.read_only_stream
    }

    pub(crate) fn access(
        &mut self,
        visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) -> BufferBarriers {
        self.access_inner::<false>(visit)
    }

    /// No current buffer writer can depend on the readers admitted in this
    /// visit. Publish their visibility and reader history together.
    pub(crate) fn read_only(
        &mut self,
        visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) -> BufferBarriers {
        self.access_inner::<true>(visit)
    }

    /// Direct read-only span check without `&mut dyn FnMut` indirection.
    #[inline]
    pub(crate) fn read_only_span(
        &mut self,
        span: &Span,
        scope: Scope,
        barriers: &mut BufferBarriers,
    ) {
        debug_assert!(!scope.write);
        if self.read_only_stream || span.len == 0 {
            return;
        }
        let prior = self.buffers.entry(span.buffer.handle).or_default();
        let (a, b) = (span.offset, span.offset + span.len);
        if prior.writers.is_empty() {
            get_or_insert(&mut prior.readers, scope).insert(a, b);
            return;
        }
        Self::check_read_with_writers(prior, span.buffer.handle, a, b, scope, true, barriers);
    }

    #[cold]
    #[inline(never)]
    fn check_read_with_writers(
        prior: &mut Buffer,
        handle: vk::Buffer,
        a: u64,
        b: u64,
        scope: Scope,
        record_reader: bool,
        barriers: &mut BufferBarriers,
    ) {
        let mut source = Scope::default();
        let mut conflicts = Ranges::default();
        let mut visible_supersets: smallvec::SmallVec<[usize; 4]> = smallvec::SmallVec::new();
        let mut visible_read = false;
        for (idx, (stages, ranges)) in prior.visible.iter().enumerate() {
            if stages.contains(scope.stages) {
                if ranges.covers(a, b) {
                    visible_read = true;
                    break;
                }
                visible_supersets.push(idx);
            }
        }
        if !visible_read {
            let mut uncovered: smallvec::SmallVec<[(u64, u64); 4]> = smallvec::SmallVec::new();
            let mut next_uncovered: smallvec::SmallVec<[(u64, u64); 4]> = smallvec::SmallVec::new();
            for (writer, ranges) in &prior.writers {
                ranges.intersections(a, b, |ia, ib| {
                    if visible_supersets.is_empty() {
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
        let destination = Scope::new(scope.stages, A::MEMORY_READ, false);
        barriers.extend(
            conflicts
                .into_iter()
                .map(|(a, b)| barrier(handle, a, b, source, destination)),
        );
        if !visible_read {
            get_or_insert(&mut prior.visible, scope.stages).insert(a, b);
        }
        if record_reader {
            get_or_insert(&mut prior.readers, scope).insert(a, b);
        }
    }

    fn access_inner<const READ_ONLY: bool>(
        &mut self,
        mut visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
    ) -> BufferBarriers {
        let mut barriers = BufferBarriers::new();
        visit(&mut |span, scope| {
            debug_assert!(!READ_ONLY || !scope.write);
            if span.len == 0 {
                return;
            }
            let prior = self.buffers.entry(span.buffer.handle).or_default();
            let (a, b) = (span.offset, span.offset + span.len);
            if !scope.write {
                if prior.writers.is_empty() {
                    if READ_ONLY {
                        get_or_insert(&mut prior.readers, scope).insert(a, b);
                    }
                    return;
                }
                Self::check_read_with_writers(
                    prior,
                    span.buffer.handle,
                    a,
                    b,
                    scope,
                    READ_ONLY,
                    &mut barriers,
                );
                return;
            }
            let mut source = Scope::default();
            let mut conflicts = Ranges::default();
            for (writer, ranges) in &prior.writers {
                ranges.intersections(a, b, |ia, ib| {
                    source.join(*writer);
                    conflicts.insert(ia, ib);
                });
            }
            for (reader, ranges) in &prior.readers {
                ranges.intersections(a, b, |ia, ib| {
                    source.join(*reader);
                    conflicts.insert(ia, ib);
                });
            }
            barriers.extend(
                conflicts
                    .into_iter()
                    .map(|(a, b)| barrier(span.buffer.handle, a, b, source, scope)),
            );
        });
        if READ_ONLY {
            return barriers;
        }
        // Clear old history and visibility for the complete current write set.
        // No current writer may discard another current writer or read scope.
        visit(&mut |span, scope| {
            if scope.write && span.len != 0 {
                self.buffers
                    .get_mut(&span.buffer.handle)
                    .unwrap()
                    .discard(span.offset, span.offset + span.len);
            }
        });
        visit(&mut |span, scope| {
            if span.len != 0 {
                let prior = self.buffers.get_mut(&span.buffer.handle).unwrap();
                let ranges = if scope.write {
                    self.has_writers = true;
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
        if self.read_only_stream || span.len == 0 {
            return;
        }
        let prior = self.buffers.entry(span.buffer.handle).or_default();
        let (a, b) = (span.offset, span.offset + span.len);
        if !prior.writers.is_empty() {
            get_or_insert(&mut prior.visible, scope.stages).insert(a, b);
        }
        get_or_insert(&mut prior.readers, scope).insert(a, b);
    }

    pub(crate) fn mark_transfer_writes_visible(&mut self, dst_stages: P) {
        if !self.has_writers {
            return;
        }
        let pure_transfer = |s: Scope| {
            s.access == A::TRANSFER_WRITE
                && (s.stages & !(P::COPY | P::CLEAR | P::BLIT | P::ALL_TRANSFER)).is_empty()
        };
        for buf in self.buffers.values_mut() {
            if buf.writers.is_empty() || !buf.writers.iter().all(|&(s, _)| pure_transfer(s)) {
                continue;
            }
            let mut merged: smallvec::SmallVec<[(u64, u64); 4]> = smallvec::SmallVec::new();
            for (_, ranges) in &buf.writers {
                for r in ranges.ranges() {
                    merged.push((r.start, r.end));
                }
            }
            let vis = get_or_insert(&mut buf.visible, dst_stages);
            for (a, b) in merged {
                vis.insert(a, b);
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.buffers.clear();
        self.has_writers = false;
        self.read_only_stream = false;
    }
}
