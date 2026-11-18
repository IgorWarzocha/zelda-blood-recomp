//! Keep memory scopes local to known allocations. Execution scopes remain
//! queue-wide at the selected stages, even for buffer and image barriers.
use super::scopes;
use ash::vk;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Barrier {
    pub source: vk::PipelineStageFlags2,
    pub destination: vk::PipelineStageFlags2,
    pub writers: vk::PipelineStageFlags2,
    pub memory_reads: vk::PipelineStageFlags2,
    pub memory_writes: vk::PipelineStageFlags2,
}

impl Barrier {
    fn include(&mut self, other: Self) {
        self.source |= other.source;
        self.destination |= other.destination;
        self.writers |= other.writers;
        self.memory_reads |= other.memory_reads;
        self.memory_writes |= other.memory_writes;
    }

    fn access(self) -> (vk::AccessFlags2, vk::AccessFlags2) {
        if self.writers.is_empty() {
            return (vk::AccessFlags2::NONE, vk::AccessFlags2::NONE);
        }
        (
            scopes::writes(self.writers),
            scopes::reads(self.memory_reads) | scopes::writes(self.memory_writes),
        )
    }

    fn memory(self) -> vk::MemoryBarrier2<'static> {
        let (src, dst) = self.access();
        vk::MemoryBarrier2::default()
            .src_stage_mask(self.source)
            .src_access_mask(src)
            .dst_stage_mask(self.destination)
            .dst_access_mask(dst)
    }
}

struct ImageBarrier {
    image: vk::Image,
    aspect: vk::ImageAspectFlags,
    scope: Barrier,
}

impl ImageBarrier {
    fn lower(self) -> vk::ImageMemoryBarrier2<'static> {
        let (src, dst) = self.scope.access();
        vk::ImageMemoryBarrier2::default()
            .src_stage_mask(self.scope.source)
            .src_access_mask(src)
            .dst_stage_mask(self.scope.destination)
            .dst_access_mask(dst)
            // Equal layouts and ignored queue families denote a memory
            // dependency only under synchronization2, not a transition.
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(self.image)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(self.aspect)
                    .level_count(vk::REMAINING_MIP_LEVELS)
                    .layer_count(vk::REMAINING_ARRAY_LAYERS),
            )
    }
}

#[derive(Default)]
pub(super) struct Batch {
    buffers: Vec<vk::BufferMemoryBarrier2<'static>>,
    images: Vec<vk::ImageMemoryBarrier2<'static>>,
    attachments: Vec<ImageBarrier>,
    global: Barrier,
    counts: Counts,
}

impl Batch {
    pub fn clear(&mut self) {
        self.buffers.clear();
        self.images.clear();
        self.attachments.clear();
        self.global = Barrier::default();
    }

    pub fn buffer(&mut self, handle: vk::Buffer) -> BufferBarriers<'_> {
        BufferBarriers {
            entries: &mut self.buffers,
            handle,
            last_scope: Barrier::default(),
            last_end: 0,
        }
    }

    pub fn imported(&mut self, scope: Barrier) {
        self.global.include(scope);
    }

    pub fn image(
        &mut self,
        image: vk::Image,
        aspect: vk::ImageAspectFlags,
        scope: Barrier,
        ordered_attachment: bool,
    ) {
        if scope.source.is_empty() {
            return;
        }
        let dependency = ImageBarrier {
            image,
            aspect,
            scope,
        };
        if ordered_attachment {
            self.attachments.push(dependency);
        } else {
            self.images.push(dependency.lower());
        }
    }

    pub fn needs_barrier(&self) -> bool {
        !self.buffers.is_empty() || !self.images.is_empty() || !self.global.source.is_empty()
    }

    pub fn emit(&mut self, device: &ash::Device, command: vk::CommandBuffer) {
        // The external hazard ends rendering. Potentially implicit attachment
        // ordering must now be made explicit between rendering instances.
        self.images
            .extend(self.attachments.drain(..).map(ImageBarrier::lower));
        let memory = (!self.global.source.is_empty()).then(|| self.global.memory());
        unsafe {
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default()
                    .memory_barriers(memory.as_slice())
                    .buffer_memory_barriers(&self.buffers)
                    .image_memory_barriers(&self.images),
            );
        }
        self.counts
            .record(self.buffers.len(), self.images.len(), memory.is_some());
    }
}

pub(super) struct BufferBarriers<'a> {
    entries: &'a mut Vec<vk::BufferMemoryBarrier2<'static>>,
    handle: vk::Buffer,
    last_scope: Barrier,
    last_end: u64,
}

impl BufferBarriers<'_> {
    pub fn push(&mut self, start: u64, end: u64, scope: Barrier) {
        if scope.source.is_empty() {
            return;
        }
        debug_assert!(start < end && start >= self.last_end);
        if self.last_scope == scope {
            let last = self.entries.last_mut().unwrap();
            if self.last_end == start {
                last.size = end - last.offset;
            } else {
                let next = (*last).offset(start).size(end - start);
                self.entries.push(next);
            }
        } else {
            let (src, dst) = scope.access();
            self.entries.push(
                vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(scope.source)
                    .src_access_mask(src)
                    .dst_stage_mask(scope.destination)
                    .dst_access_mask(dst)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(self.handle)
                    .offset(start)
                    .size(end - start),
            );
            self.last_scope = scope;
        }
        self.last_end = end;
    }
}

#[derive(Default)]
struct Counts {
    commands: u64,
    buffers: u64,
    images: u64,
    imported: u64,
    peak_scopes: usize,
}

impl Counts {
    fn record(&mut self, buffers: usize, images: usize, imported: bool) {
        self.commands += 1;
        self.buffers += buffers as u64;
        self.images += images as u64;
        self.imported += u64::from(imported);
        self.peak_scopes = self.peak_scopes.max(buffers + images);
        if self.commands.is_power_of_two() {
            eprintln!(
                "vk.dependencies commands={} buffer_barriers={} image_barriers={} imported_global={} peak_scoped_barriers={}",
                self.commands, self.buffers, self.images, self.imported, self.peak_scopes,
            );
        }
    }
}
