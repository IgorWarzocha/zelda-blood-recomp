//! Original physical buffer consumers retain their exact spans and scopes.
use crate::allocation::Span;
use ash::vk;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct Scope {
    pub(crate) stages: P,
    pub(crate) access: A,
    pub(crate) write: bool,
}

impl Scope {
    pub(crate) fn new(stages: P, access: A, write: bool) -> Self {
        Self {
            stages,
            access,
            write,
        }
    }

    pub(crate) fn join(&mut self, other: Self) {
        self.stages |= other.stages;
        self.access |= other.access;
        self.write |= other.write;
    }
}

#[derive(Clone)]
pub(crate) struct Use {
    pub(crate) span: Span,
    pub(crate) scope: Scope,
}

#[derive(Clone, Copy)]
pub(crate) struct UseRef<'a> {
    pub(crate) span: &'a Span,
    pub(crate) scope: Scope,
}
impl Use {
    pub(crate) fn borrow(&self) -> UseRef<'_> {
        UseRef {
            span: &self.span,
            scope: self.scope,
        }
    }
}

pub(crate) fn barrier(
    handle: vk::Buffer,
    a: u64,
    b: u64,
    src: Scope,
    dst: Scope,
) -> vk::BufferMemoryBarrier2<'static> {
    vk::BufferMemoryBarrier2::default()
        .buffer(handle)
        .offset(a)
        .size(b - a)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(src.stages)
        .src_access_mask(src.access)
        .dst_stage_mask(dst.stages)
        .dst_access_mask(dst.access)
}
