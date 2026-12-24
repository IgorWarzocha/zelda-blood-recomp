//! Exact byte hazard ledger backed by Blood (`blood/hazards`) over flat caller-owned slices.
use super::Scope;
use crate::allocation::Span;
use ash::vk;
use blood_ffi::hazards::{Barrier as ZbBarrier, Hazards as ZbHazards, SpanScope as ZbSpanScope};

pub(crate) type BufferBarriers = smallvec::SmallVec<[vk::BufferMemoryBarrier2<'static>; 4]>;

#[inline(always)]
fn to_vk_barrier(b: &ZbBarrier) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(ash::vk::Handle::from_raw(b.buffer))
        .offset(b.offset)
        .size(b.size)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(vk::PipelineStageFlags2::from_raw(b.src_stages))
        .src_access_mask(vk::AccessFlags2::from_raw(b.src_access))
        .dst_stage_mask(vk::PipelineStageFlags2::from_raw(b.dst_stages))
        .dst_access_mask(vk::AccessFlags2::from_raw(b.dst_access))
}

#[derive(Default)]
pub(crate) struct Hazards {
    inner: ZbHazards,
}

impl Hazards {
    #[inline]
    pub(crate) fn read_only_span(
        &mut self,
        span: &Span,
        scope: Scope,
        barriers: &mut BufferBarriers,
    ) {
        debug_assert!(!scope.write);
        if span.len == 0 {
            return;
        }
        let raw_span = [ZbSpanScope::new(
            ash::vk::Handle::as_raw(span.buffer.handle),
            span.offset,
            span.len,
            scope.stages.as_raw(),
            scope.access.as_raw(),
            false,
        )];
        let emitted = self.inner.read_only_batch(&raw_span);
        if !emitted.is_empty() {
            barriers.extend(emitted.iter().map(to_vk_barrier));
        }
    }

    #[inline]
    pub(crate) fn read_only_batch(
        &mut self,
        spans: &[ZbSpanScope],
        barriers: &mut BufferBarriers,
    ) {
        if spans.is_empty() {
            return;
        }
        let emitted = self.inner.read_only_batch(spans);
        if !emitted.is_empty() {
            barriers.extend(emitted.iter().map(to_vk_barrier));
        }
    }

    // Replay the projection to acquire, invalidate, then install. Only
    // installation reports writes to the host visibility / sparse owner.
    pub(crate) fn access(
        &mut self,
        mut visit: impl FnMut(&mut dyn FnMut(&Span, Scope)),
        mut on_write: impl FnMut(&Span),
    ) -> BufferBarriers {
        let mut raw_spans: smallvec::SmallVec<[ZbSpanScope; 16]> = smallvec::SmallVec::new();
        visit(&mut |span, scope| {
            if span.len == 0 {
                return;
            }
            if scope.write {
                on_write(span);
            }
            raw_spans.push(ZbSpanScope::new(
                ash::vk::Handle::as_raw(span.buffer.handle),
                span.offset,
                span.len,
                scope.stages.as_raw(),
                scope.access.as_raw(),
                scope.write,
            ));
        });
        let mut barriers = BufferBarriers::new();
        if raw_spans.is_empty() {
            return barriers;
        }
        let emitted = self.inner.access_batch(&raw_spans);
        if !emitted.is_empty() {
            barriers.extend(emitted.iter().map(to_vk_barrier));
        }
        barriers
    }

    #[inline]
    pub(crate) fn mark_transfer_writes_visible(&mut self, dst_stages: vk::PipelineStageFlags2) {
        self.inner.mark_transfer_writes_visible(dst_stages.as_raw());
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.inner.reset();
    }
}
