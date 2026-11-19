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
mod images;
mod scopes;
use barriers::{Barrier, Batch};
pub(super) use images::{Accesses, ImageAccesses};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Resource {
    Buffer(vk::Buffer),
    Image(vk::Image, vk::ImageAspectFlags),
    Imported,
    ImmutableCopySource,
}

impl Resource {
    fn key(self) -> (u8, u64, u32) {
        match self {
            Self::Buffer(buffer) => (0, buffer.as_raw(), 0),
            Self::Image(image, aspect) => (1, image.as_raw(), aspect.as_raw()),
            Self::Imported => (2, 0, 0),
            Self::ImmutableCopySource => (3, 0, 0),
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
struct WholeState {
    hazard: State,
    // The renderer owns this ledger and generations never repeat. Membership
    // is monotonic only inside this exact body; it is not completion evidence.
    image_body: u64,
}

#[derive(Default)]
pub(super) struct Dependencies {
    whole: HashMap<Resource, WholeState>,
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

    fn record(
        &mut self,
        accesses: Accesses<'_>,
        batch: &mut super::recording::RecordingBatch,
    ) -> bool {
        let Accesses {
            mut entries,
            images,
        } = accesses;
        // These owners are initialized before submission and can only be
        // named as transfer sources. Their physical lifetime is still tracked
        // by the consuming recording; they have no queue-local hazards.
        let before = entries.len();
        entries.retain(|access| access.resource != Resource::ImmutableCopySource);
        let skipped = (before - entries.len()) as u64;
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
        if !entries.is_sorted_by_key(key) {
            entries.sort_unstable_by_key(key);
        }
        self.barriers.clear();
        // Prepared images are already canonical. Merge the current operation's
        // aliases before touching the ledger, without copying the retained
        // geometry into a new vector or sorting it again on every draw.
        let mut images = images.iter().copied().peekable();
        for group in entries.chunk_by_mut(|a, b| a.resource == b.resource) {
            let resource = group[0].resource;
            while let Some(image) = images.next_if(|image| image.resource.key() < resource.key()) {
                self.record_whole(image, batch);
            }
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
            if let Some(image) = images.next_if(|image| image.resource == resource) {
                access.stage |= image.stage;
                access.write |= image.write;
            }
            self.record_whole(access, batch);
        }
        for image in images {
            self.record_whole(image, batch);
        }
        // Queue submission performs the host-write memory-domain operation.
        // All mapped snapshots are flushed/published before that submission;
        // repeating HOST barriers at every resource use adds no visibility.
        self.barriers.needs_barrier()
    }

    fn record_whole(&mut self, access: Access, batch: &mut super::recording::RecordingBatch) {
        let entry = self.whole.entry(access.resource).or_default();
        let state = &mut entry.hazard;
        let Resource::Image(image, aspect) = access.resource else {
            // Imported aliases can cross VkBuffer handles; no single buffer
            // barrier can publish this memory domain.
            self.barriers
                .imported(state.record(access.stage, access.write));
            return;
        };
        if entry.image_body != batch.generation {
            batch.images.insert(image);
            entry.image_body = batch.generation;
        }
        // Ordered attachment operations within ONE rendering instance need
        // no external memory dependency. Shader aliases never qualify.
        let framebuffer = vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT
            | vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS;
        let ordered_attachment = access.write
            && framebuffer.contains(access.stage | state.writer | state.readers)
            && batch
                .rendering
                .as_ref()
                .is_some_and(|scope| scope.images.contains(&image));
        let dependency = state.record(access.stage, access.write);
        self.barriers
            .image(image, aspect, dependency, ordered_attachment);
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
        self.order_prepared_accesses(command, Accesses::local(accesses));
    }

    pub(super) fn order_prepared_accesses(
        &mut self,
        command: vk::CommandBuffer,
        accesses: Accesses<'_>,
    ) {
        let batch = self
            .submissions
            .recording
            .as_mut()
            .expect("image use requires recording");
        assert_eq!(
            batch.command, command,
            "image use belongs to its actual body"
        );
        if self.dependencies.record(accesses, batch) {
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
