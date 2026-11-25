//! Original admitted buffer consumers lend the entry dependency's scalar scope.
//! Exact spans remain with the operation for aliases and in-stream hazards.
use super::Scope;
use crate::{GpuCaps, allocation::Span};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BufferScope {
    pub scope: Scope,
    pub conditional_write: bool,
}

impl BufferScope {
    pub fn add(&mut self, span: &Span, scope: Scope) {
        if span.len != 0 && !scope.stages.is_empty() {
            self.scope.join(scope);
            self.conditional_write |= scope.write && span.buffer.conditional;
        }
    }

    pub fn join(&mut self, other: Self) {
        self.scope.join(other.scope);
        self.conditional_write |= other.conditional_write;
    }

    pub fn covers(self, current: Self) -> bool {
        (current.scope.stages & !self.scope.stages).is_empty()
            && (current.scope.access & !self.scope.access).is_empty()
            && (!current.scope.write || self.scope.write)
            && (!current.conditional_write || self.conditional_write)
    }

    pub fn entry(self, caps: &GpuCaps) -> Option<vk::MemoryBarrier2<'static>> {
        if self.scope.stages.is_empty() {
            return None;
        }
        let mut stages =
            P::VERTEX_SHADER | P::FRAGMENT_SHADER | P::COMPUTE_SHADER | P::ALL_TRANSFER;
        if caps.core.geometry_shader != 0 {
            stages |= P::GEOMETRY_SHADER;
        }
        if caps.core.tessellation_shader != 0 {
            stages |= P::TESSELLATION_CONTROL_SHADER | P::TESSELLATION_EVALUATION_SHADER;
        }
        if caps.mesh_shader {
            stages |= P::MESH_SHADER_EXT;
        }
        if caps.task_shader {
            stages |= P::TASK_SHADER_EXT;
        }
        let mut access = A::MEMORY_WRITE;
        if self.scope.write {
            stages |= P::VERTEX_ATTRIBUTE_INPUT | P::INDEX_INPUT | P::DRAW_INDIRECT;
            access |= A::MEMORY_READ;
        }
        if self.conditional_write {
            stages |= P::CONDITIONAL_RENDERING_EXT;
        }
        Some(
            vk::MemoryBarrier2::default()
                .src_stage_mask(stages)
                .src_access_mask(access)
                .dst_stage_mask(self.scope.stages)
                .dst_access_mask(self.scope.access),
        )
    }
}
