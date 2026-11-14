//! Access scopes for the execution stages declared by the resource ledger.
use ash::vk;

fn classes() -> [(vk::PipelineStageFlags2, vk::AccessFlags2, vk::AccessFlags2); 11] {
    use vk::{AccessFlags2 as A, PipelineStageFlags2 as S};
    [
        (
            S::VERTEX_SHADER
                | S::TESSELLATION_CONTROL_SHADER
                | S::TESSELLATION_EVALUATION_SHADER
                | S::GEOMETRY_SHADER
                | S::FRAGMENT_SHADER
                | S::COMPUTE_SHADER
                | S::TASK_SHADER_EXT
                | S::MESH_SHADER_EXT,
            A::UNIFORM_READ | A::SHADER_READ,
            A::SHADER_WRITE,
        ),
        (
            S::ALL_TRANSFER | S::COPY | S::BLIT | S::RESOLVE,
            A::TRANSFER_READ,
            A::TRANSFER_WRITE,
        ),
        (S::CLEAR, A::NONE, A::TRANSFER_WRITE),
        (
            S::COLOR_ATTACHMENT_OUTPUT,
            A::COLOR_ATTACHMENT_READ,
            A::COLOR_ATTACHMENT_WRITE,
        ),
        (
            S::EARLY_FRAGMENT_TESTS | S::LATE_FRAGMENT_TESTS,
            A::DEPTH_STENCIL_ATTACHMENT_READ,
            A::DEPTH_STENCIL_ATTACHMENT_WRITE,
        ),
        (
            S::VERTEX_INPUT,
            A::INDEX_READ | A::VERTEX_ATTRIBUTE_READ,
            A::NONE,
        ),
        (S::INDEX_INPUT, A::INDEX_READ, A::NONE),
        (S::VERTEX_ATTRIBUTE_INPUT, A::VERTEX_ATTRIBUTE_READ, A::NONE),
        (S::DRAW_INDIRECT, A::INDIRECT_COMMAND_READ, A::NONE),
        (
            S::FRAGMENT_SHADING_RATE_ATTACHMENT_KHR,
            A::FRAGMENT_SHADING_RATE_ATTACHMENT_READ_KHR,
            A::NONE,
        ),
        (S::HOST, A::HOST_READ, A::HOST_WRITE),
    ]
}

fn access(stages: vk::PipelineStageFlags2, write: bool) -> vk::AccessFlags2 {
    let mut access = vk::AccessFlags2::NONE;
    let mut known = vk::PipelineStageFlags2::NONE;
    for (class, reads, writes) in classes() {
        known |= class;
        if stages.intersects(class) {
            access |= if write { writes } else { reads };
        }
    }
    // New stages and aggregate ALL_COMMANDS/ALL_GRAPHICS declarations stay
    // conservative until their access contract is represented above.
    if !(stages & !known).is_empty() {
        access |= if write {
            vk::AccessFlags2::MEMORY_WRITE
        } else {
            vk::AccessFlags2::MEMORY_READ
        };
    }
    access
}

pub(super) fn reads(stages: vk::PipelineStageFlags2) -> vk::AccessFlags2 {
    access(stages, false)
}

pub(super) fn writes(stages: vk::PipelineStageFlags2) -> vk::AccessFlags2 {
    access(stages, true)
}
