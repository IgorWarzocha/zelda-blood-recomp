//! Queue-local hazards, independent of submission and physical retirement.
//!
//! Whole native resources are the ownership unit here. Imported buffers share
//! one alias domain; private buffers and images cannot alias one another.
use super::{
    BufferBinding, GameRenderer,
    graphics::{DescriptorBinding, ImageBinding},
};
use ash::vk;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Resource {
    Buffer(vk::Buffer),
    Image(vk::Image),
    Imported,
}

#[derive(Clone, Copy)]
pub(super) struct Access {
    resource: Resource,
    stage: vk::PipelineStageFlags2,
    write: bool,
}

impl Access {
    /// Private staging/scratch has no guest-visible imported alias domain.
    pub(super) fn private_buffer(
        buffer: vk::Buffer,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Self {
        Self {
            resource: Resource::Buffer(buffer),
            stage,
            write,
        }
    }
}

#[derive(Default)]
struct State {
    writer: vk::PipelineStageFlags2,
    visible: vk::PipelineStageFlags2,
    readers: vk::PipelineStageFlags2,
}

#[derive(Default)]
pub(super) struct Dependencies(HashMap<Resource, State>);

impl Dependencies {
    pub(super) fn forget(&mut self, resource: Resource) {
        self.0.remove(&resource);
    }

    pub(super) fn record(
        &mut self,
        accesses: Vec<Access>,
        attachments: &[vk::Image],
    ) -> Vec<vk::MemoryBarrier2<'static>> {
        // Merge aliases within this operation, not between its own stages.
        let mut operation = HashMap::<Resource, Access>::with_capacity(accesses.len());
        for access in accesses {
            operation
                .entry(access.resource)
                .and_modify(|a| {
                    a.stage |= access.stage;
                    a.write |= access.write;
                })
                .or_insert(access);
        }
        let mut source = vk::PipelineStageFlags2::NONE;
        let mut destination = vk::PipelineStageFlags2::NONE;
        let mut attachment_source = vk::PipelineStageFlags2::NONE;
        let mut attachment_destination = vk::PipelineStageFlags2::NONE;
        for (resource, access) in operation {
            let state = self.0.entry(resource).or_default();
            // Ordered attachment operations within ONE rendering instance need
            // no external memory dependency. Shader aliases never qualify.
            let framebuffer = vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS;
            let ordered_attachment = matches!(resource, Resource::Image(image) if attachments.contains(&image))
                && framebuffer.contains(access.stage | state.writer | state.readers);
            if access.write {
                let prior = state.writer | state.readers;
                if !prior.is_empty() && !ordered_attachment {
                    source |= prior;
                    destination |= access.stage;
                } else if !prior.is_empty() {
                    attachment_source |= prior;
                    attachment_destination |= access.stage;
                }
                *state = State {
                    writer: access.stage,
                    ..State::default()
                };
            } else {
                // Retain the producer until overwritten: making a write visible
                // to fragment sampling does not make it visible to vertex fetch.
                if !state.writer.is_empty() && !state.visible.contains(access.stage) {
                    source |= state.writer;
                    destination |= access.stage;
                    state.visible |= access.stage;
                }
                state.readers |= access.stage;
            }
        }
        // Queue submission performs the host-write memory-domain operation.
        // All mapped snapshots are flushed/published before that submission;
        // repeating HOST barriers at every resource use adds no visibility.
        let mut barriers = Vec::new();
        if !source.is_empty() {
            // A non-framebuffer hazard ends the instance. Include the
            // attachment dependency too before re-entering rendering.
            source |= attachment_source;
            destination |= attachment_destination;
            barriers.push(
                vk::MemoryBarrier2::default()
                    .src_stage_mask(source)
                    .src_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(destination)
                    .dst_access_mask(
                        vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE,
                    ),
            );
        }
        barriers
    }
}

impl GameRenderer {
    pub(super) fn buffer_access(
        &self,
        id: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        let buffer = &self.buffers[&id];
        Access {
            resource: if buffer.is_imported() {
                Resource::Imported
            } else {
                Resource::Buffer(buffer.buffer)
            },
            stage,
            write,
        }
    }

    pub(super) fn image_access(
        &self,
        view: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        Access {
            resource: Resource::Image(self.graphics.dependency_image(view)),
            stage,
            write,
        }
    }

    pub(super) fn texture_access(
        &self,
        image: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        Access {
            resource: Resource::Image(self.graphics.images[&image].handle),
            stage,
            write,
        }
    }

    pub(super) fn descriptor_accesses(
        &self,
        declarations: &[DescriptorBinding],
        buffers: &[BufferBinding],
        images: &[ImageBinding],
    ) -> Vec<Access> {
        let mut accesses = Vec::with_capacity(buffers.len() + images.len());
        for binding in buffers {
            if let Some(decl) = declarations.iter().find(|d| d.binding == binding.binding) {
                accesses.push(self.buffer_access(
                    binding.buffer,
                    shader_stages(decl.stages),
                    decl.kind == vk::DescriptorType::STORAGE_BUFFER,
                ));
            }
        }
        for binding in images {
            if let (Some(view), Some(decl)) = (
                binding.view,
                declarations.iter().find(|d| d.binding == binding.binding),
            ) {
                if decl.kind == vk::DescriptorType::SAMPLER {
                    continue;
                }
                if matches!(
                    decl.kind,
                    vk::DescriptorType::UNIFORM_TEXEL_BUFFER
                        | vk::DescriptorType::STORAGE_TEXEL_BUFFER
                ) {
                    let (buffer, _, _) = self
                        .texel_buffer_range(view)
                        .expect("validated texel descriptor");
                    accesses.push(self.buffer_access(
                        buffer,
                        shader_stages(decl.stages),
                        decl.kind == vk::DescriptorType::STORAGE_TEXEL_BUFFER,
                    ));
                    continue;
                }
                accesses.push(self.image_access(
                    view,
                    shader_stages(decl.stages),
                    decl.kind == vk::DescriptorType::STORAGE_IMAGE,
                ));
            }
        }
        accesses
    }

    pub(super) fn order_accesses(&mut self, command: vk::CommandBuffer, accesses: Vec<Access>) {
        let attachments = self
            .submissions
            .recording
            .as_ref()
            .and_then(|batch| batch.rendering.as_ref())
            .map_or(&[][..], |scope| scope.images.as_slice());
        let barriers = self.dependencies.record(accesses, attachments);
        if barriers.is_empty() {
            return;
        }
        self.end_rendering_scope();
        unsafe {
            self.logical.device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().memory_barriers(&barriers),
            );
        }
    }
}

pub(super) fn shader_stages(flags: vk::ShaderStageFlags) -> vk::PipelineStageFlags2 {
    let mut stages = vk::PipelineStageFlags2::NONE;
    for (shader, stage) in [
        (
            vk::ShaderStageFlags::VERTEX,
            vk::PipelineStageFlags2::VERTEX_SHADER,
        ),
        (
            vk::ShaderStageFlags::TESSELLATION_CONTROL,
            vk::PipelineStageFlags2::TESSELLATION_CONTROL_SHADER,
        ),
        (
            vk::ShaderStageFlags::TESSELLATION_EVALUATION,
            vk::PipelineStageFlags2::TESSELLATION_EVALUATION_SHADER,
        ),
        (
            vk::ShaderStageFlags::GEOMETRY,
            vk::PipelineStageFlags2::GEOMETRY_SHADER,
        ),
        (
            vk::ShaderStageFlags::FRAGMENT,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
        ),
        (
            vk::ShaderStageFlags::COMPUTE,
            vk::PipelineStageFlags2::COMPUTE_SHADER,
        ),
        (
            vk::ShaderStageFlags::TASK_EXT,
            vk::PipelineStageFlags2::TASK_SHADER_EXT,
        ),
        (
            vk::ShaderStageFlags::MESH_EXT,
            vk::PipelineStageFlags2::MESH_SHADER_EXT,
        ),
    ] {
        if flags.contains(shader) {
            stages |= stage;
        }
    }
    stages
}
