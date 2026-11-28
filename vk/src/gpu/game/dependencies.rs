//! Queue-local image hazards for presentation and preparation surfaces.
use super::GameRenderer;
use ash::vk;
use ash::vk::Handle;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Resource {
    Image(vk::Image, vk::ImageAspectFlags),
}

impl Resource {
    fn key(self) -> (u64, u32) {
        let Self::Image(image, aspect) = self;
        (image.as_raw(), aspect.as_raw())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Access {
    resource: Resource,
    stage: vk::PipelineStageFlags2,
    write: bool,
}

#[derive(Clone, Copy, Default)]
struct State {
    writer: vk::PipelineStageFlags2,
    visible: vk::PipelineStageFlags2,
    readers: vk::PipelineStageFlags2,
}

impl State {
    fn record(
        &mut self,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Option<(
        vk::PipelineStageFlags2,
        vk::AccessFlags2,
        vk::PipelineStageFlags2,
        vk::AccessFlags2,
    )> {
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
            if !self.writer.is_empty() && !self.visible.contains(stage) {
                source = self.writer;
                writer = self.writer;
                self.visible |= stage;
            }
            self.readers |= stage;
        }
        if source.is_empty() {
            return None;
        }
        let (src_access, dst_access) = if writer.is_empty() {
            (vk::AccessFlags2::NONE, vk::AccessFlags2::NONE)
        } else {
            let dst = if write {
                stage_reads(stage) | stage_writes(stage)
            } else {
                stage_reads(stage)
            };
            (stage_writes(writer), dst)
        };
        Some((source, src_access, stage, dst_access))
    }
}

fn stage_reads(stages: vk::PipelineStageFlags2) -> vk::AccessFlags2 {
    if stages.intersects(
        vk::PipelineStageFlags2::ALL_TRANSFER
            | vk::PipelineStageFlags2::COPY
            | vk::PipelineStageFlags2::BLIT
            | vk::PipelineStageFlags2::RESOLVE,
    ) {
        vk::AccessFlags2::TRANSFER_READ
    } else {
        vk::AccessFlags2::MEMORY_READ
    }
}

fn stage_writes(stages: vk::PipelineStageFlags2) -> vk::AccessFlags2 {
    if stages.intersects(
        vk::PipelineStageFlags2::ALL_TRANSFER
            | vk::PipelineStageFlags2::COPY
            | vk::PipelineStageFlags2::BLIT
            | vk::PipelineStageFlags2::RESOLVE
            | vk::PipelineStageFlags2::CLEAR,
    ) {
        vk::AccessFlags2::TRANSFER_WRITE
    } else {
        vk::AccessFlags2::MEMORY_WRITE
    }
}

#[derive(Default)]
struct WholeState {
    hazard: State,
    image_body: u64,
}

#[derive(Default)]
pub(super) struct Dependencies {
    whole: HashMap<Resource, WholeState>,
    barriers: Vec<vk::ImageMemoryBarrier2<'static>>,
}

impl Dependencies {
    pub(super) fn forget(&mut self, resource: Resource) {
        self.whole.remove(&resource);
    }

    fn record(
        &mut self,
        mut entries: Vec<Access>,
        batch: &mut super::recording::RecordingBatch,
    ) -> bool {
        if !entries.is_sorted_by_key(|a| a.resource.key()) {
            entries.sort_unstable_by_key(|a| a.resource.key());
        }
        self.barriers.clear();
        for group in entries.chunk_by(|a, b| a.resource == b.resource) {
            let mut access = group[0];
            for alias in &group[1..] {
                access.stage |= alias.stage;
                access.write |= alias.write;
            }
            let Resource::Image(image, aspect) = access.resource;
            let entry = self.whole.entry(access.resource).or_default();
            if entry.image_body != batch.generation {
                batch.images.insert(image);
                entry.image_body = batch.generation;
            }
            if let Some((src_stage, src_access, dst_stage, dst_access)) =
                entry.hazard.record(access.stage, access.write)
            {
                self.barriers.push(
                    vk::ImageMemoryBarrier2::default()
                        .src_stage_mask(src_stage)
                        .src_access_mask(src_access)
                        .dst_stage_mask(dst_stage)
                        .dst_access_mask(dst_access)
                        .old_layout(vk::ImageLayout::GENERAL)
                        .new_layout(vk::ImageLayout::GENERAL)
                        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                        .image(image)
                        .subresource_range(
                            vk::ImageSubresourceRange::default()
                                .aspect_mask(aspect)
                                .level_count(vk::REMAINING_MIP_LEVELS)
                                .layer_count(vk::REMAINING_ARRAY_LAYERS),
                        ),
                );
            }
        }
        !self.barriers.is_empty()
    }
}

impl GameRenderer {
    pub(super) fn texture_access(
        &self,
        image: u64,
        stage: vk::PipelineStageFlags2,
        write: bool,
    ) -> Access {
        let texture = &self.graphics.images[&image];
        Access {
            resource: Resource::Image(texture.handle, texture.aspect),
            stage,
            write,
        }
    }

    pub(super) fn order_accesses(&mut self, command: vk::CommandBuffer, accesses: Vec<Access>) {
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
            unsafe {
                self.logical.device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default()
                        .image_memory_barriers(&self.dependencies.barriers),
                );
            }
        }
    }
}
