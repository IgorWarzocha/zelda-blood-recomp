//! Queue-local hazards, independent of submission and physical retirement.
//!
//! Private buffer byte ranges and native images keep their memory scopes.
//! Imported buffers share one alias domain across Vulkan handles.
use super::GameRenderer;
use ash::vk;
use ash::vk::Handle;
use std::collections::HashMap;

mod barriers;
mod buffers;
mod scopes;
use barriers::{Barrier, Batch};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Resource {
    Buffer(vk::Buffer),
    Image(vk::Image, vk::ImageAspectFlags),
    Imported,
    ImmutableCopySource,
}

impl Resource {
    fn key(self) -> (u8, u64) {
        match self {
            Self::Buffer(buffer) => (0, buffer.as_raw()),
            Self::Image(image, _) => (1, image.as_raw()),
            Self::Imported => (2, 0),
            Self::ImmutableCopySource => (3, 0),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Access {
    resource: Resource,
    // Half-open bytes, ignored for whole-image and imported-alias domains.
    range: (u64, u64),
    stage: vk::PipelineStageFlags2,
    write: bool,
}

impl Access {
    pub(super) fn image(self) -> Option<vk::Image> {
        match self.resource {
            Resource::Image(image, _) => Some(image),
            _ => None,
        }
    }

    /// Private staging/scratch has no guest-visible imported alias domain.
    pub(super) fn private_buffer_range(
        buffer: vk::Buffer,
        offset: u64,
        size: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Self {
        Self {
            resource: Resource::Buffer(buffer),
            range: (
                offset,
                offset
                    .checked_add(size)
                    .expect("validated dependency range"),
            ),
            stage,
            write,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct State {
    writer: vk::PipelineStageFlags2,
    visible: vk::PipelineStageFlags2,
    readers: vk::PipelineStageFlags2,
}

impl State {
    fn read_covered(self, stage: vk::PipelineStageFlags2) -> bool {
        self.readers.contains(stage) && (self.writer.is_empty() || self.visible.contains(stage))
    }

    fn record(&mut self, stage: vk::PipelineStageFlags2, write: bool) -> Barrier {
        let mut source = vk::PipelineStageFlags2::NONE;
        let mut writer = vk::PipelineStageFlags2::NONE;
        if write {
            source = self.writer | self.readers;
            writer = self.writer;
            *self = Self {
                writer: stage,
                ..Self::default()
            };
        } else {
            // Visibility at one consumer stage does not publish to another.
            if !self.writer.is_empty() && !self.visible.contains(stage) {
                source = self.writer;
                writer = self.writer;
                self.visible |= stage;
            }
            self.readers |= stage;
        }
        Barrier {
            source,
            destination: if source.is_empty() {
                vk::PipelineStageFlags2::NONE
            } else {
                stage
            },
            // Earlier readers need execution ordering only. Availability and
            // visibility belong to actual producers and their consumer classes.
            writers: writer,
            memory_reads: if writer.is_empty() {
                vk::PipelineStageFlags2::NONE
            } else {
                stage
            },
            memory_writes: if !writer.is_empty() && write {
                stage
            } else {
                vk::PipelineStageFlags2::NONE
            },
        }
    }
}

#[derive(Default)]
pub(super) struct Dependencies {
    whole: HashMap<Resource, State>,
    buffers: HashMap<vk::Buffer, buffers::Buffer>,
    buffer_replacement: Vec<buffers::Span>,
    barriers: Batch,
    immutable_copy_reads: u64,
}

impl Dependencies {
    pub(super) fn private_buffer_writers(
        &self,
        buffer: vk::Buffer,
        start: u64,
        end: u64,
    ) -> vk::PipelineStageFlags2 {
        self.buffers
            .get(&buffer)
            .map_or(vk::PipelineStageFlags2::NONE, |history| {
                history.writers(start, end)
            })
    }

    pub(super) fn forget(&mut self, resource: Resource) {
        match resource {
            Resource::Buffer(buffer) => {
                self.buffers.remove(&buffer);
            }
            _ => {
                self.whole.remove(&resource);
            }
        }
    }

    fn record(&mut self, mut accesses: Vec<Access>, attachments: &[vk::Image]) -> bool {
        // These owners are initialized before submission and can only be
        // named as transfer sources. Their physical lifetime is still tracked
        // by the consuming recording; they have no queue-local hazards.
        let before = accesses.len();
        accesses.retain(|access| access.resource != Resource::ImmutableCopySource);
        let skipped = (before - accesses.len()) as u64;
        if skipped != 0 {
            let previous = self.immutable_copy_reads;
            self.immutable_copy_reads += skipped;
            if previous.leading_zeros() != self.immutable_copy_reads.leading_zeros() {
                eprintln!(
                    "vk.dependencies immutable_copy_reads_skipped={}; completion ownership unchanged",
                    self.immutable_copy_reads
                );
            }
        }
        // Group the supplied storage in place, including single-use snapshots.
        // Merge aliases within this operation, not between its own stages.
        // One ordering supplies both resource groups and each buffer's byte
        // ranges. Sorting the groups again repeats the same command work.
        let key = |access: &Access| {
            // Imported aliases and images are whole-domain. Their byte
            // order cannot refine the collision, so do not sort on it.
            let range = match access.resource {
                Resource::Buffer(_) => access.range,
                _ => (0, 0),
            };
            (access.resource.key(), range)
        };
        if !accesses.is_sorted_by_key(key) {
            accesses.sort_unstable_by_key(key);
        }
        self.barriers.clear();
        for group in accesses.chunk_by_mut(|a, b| a.resource == b.resource) {
            let resource = group[0].resource;
            if let Resource::Buffer(buffer) = resource {
                self.buffers.entry(buffer).or_default().record(
                    group,
                    &mut self.barriers.buffer(buffer),
                    &mut self.buffer_replacement,
                );
                continue;
            }
            let mut access = group[0];
            for alias in &group[1..] {
                access.stage |= alias.stage;
                access.write |= alias.write;
            }
            let state = self.whole.entry(resource).or_default();
            let Resource::Image(image, aspect) = resource else {
                // Imported aliases can cross VkBuffer handles; no single
                // buffer barrier can publish this memory domain.
                self.barriers
                    .imported(state.record(access.stage, access.write));
                continue;
            };
            // Ordered attachment operations within ONE rendering instance need
            // no external memory dependency. Shader aliases never qualify.
            let framebuffer = vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS;
            let ordered_attachment = access.write
                && framebuffer.contains(access.stage | state.writer | state.readers)
                && attachments.contains(&image);
            let dependency = state.record(access.stage, access.write);
            self.barriers
                .image(image, aspect, dependency, ordered_attachment);
        }
        // Queue submission performs the host-write memory-domain operation.
        // All mapped snapshots are flushed/published before that submission;
        // repeating HOST barriers at every resource use adds no visibility.
        self.barriers.needs_barrier()
    }
}

impl GameRenderer {
    pub(super) fn buffer_range_access(
        &self,
        id: u64,
        offset: u64,
        size: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        let buffer = if !write && stage == vk::PipelineStageFlags2::COPY {
            self.copy_read_buffer(id)
                .expect("validated transfer source")
        } else {
            &self.buffers[&id]
        };
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= buffer.size)
            .expect("validated buffer dependency range");
        Access {
            resource: if buffer.is_cached_copy_source() {
                Resource::ImmutableCopySource
            } else if buffer.is_imported() {
                Resource::Imported
            } else {
                Resource::Buffer(buffer.buffer)
            },
            range: (offset, end),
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
        self.texture_dependency(self.graphics.dependency_texture(view), stage, write)
    }

    pub(super) fn texture_access(
        &self,
        image: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        self.texture_dependency(&self.graphics.images[&image], stage, write)
    }

    fn texture_dependency(
        &self,
        texture: &super::graphics::texture::Texture,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        Access {
            resource: Resource::Image(texture.handle, texture.aspect),
            range: (0, u64::MAX),
            stage,
            write,
        }
    }

    pub(super) fn order_accesses(&mut self, command: vk::CommandBuffer, accesses: Vec<Access>) {
        self.note_image_uses(command, accesses.iter().copied().filter_map(Access::image));
        let attachments = self
            .submissions
            .recording
            .as_ref()
            .and_then(|batch| batch.rendering.as_ref())
            .map_or(&[][..], |scope| scope.images.as_slice());
        if self.dependencies.record(accesses, attachments) {
            self.end_rendering_scope();
            self.dependencies
                .barriers
                .emit(&self.logical.device, command);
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
