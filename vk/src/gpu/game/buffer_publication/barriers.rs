//! Publication copies synchronize their destinations, not every live resource.
use super::UploadBatch;
use ash::vk;

pub(super) struct PublicationDependencies {
    buffers: Vec<vk::BufferMemoryBarrier2<'static>>,
    imported: bool,
}

impl PublicationDependencies {
    pub(super) fn new(batches: &[UploadBatch]) -> Self {
        let mut buffers = Vec::new();
        let mut imported = false;
        for batch in batches {
            if batch.imported {
                imported = true;
                continue;
            }
            let first = batch.regions.iter().map(|r| r.dst_offset).min().unwrap();
            let end = batch
                .regions
                .iter()
                .map(|r| r.dst_offset + r.size)
                .max()
                .unwrap();
            // Synchronization may cover unchanged gaps; copies never do.
            buffers.push(
                vk::BufferMemoryBarrier2::default()
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(batch.target)
                    .offset(first)
                    .size(end - first),
            );
        }
        if imported {
            static ALIAS_DOMAIN: std::sync::Once = std::sync::Once::new();
            ALIAS_DOMAIN.call_once(|| eprintln!(
                "vk: publication COPY dependencies cover the shared imported alias domain; private-only prologues use destination-buffer ranges"
            ));
            buffers.clear();
        }
        Self { buffers, imported }
    }

    pub(super) fn before(&self, device: &ash::Device, command: vk::CommandBuffer) {
        self.record(device, command, false);
    }

    pub(super) fn after(&self, device: &ash::Device, command: vk::CommandBuffer) {
        self.record(device, command, true);
    }

    fn record(&self, device: &ash::Device, command: vk::CommandBuffer, after: bool) {
        use vk::{AccessFlags2 as A, PipelineStageFlags2 as S};
        let consumer = S::ALL_COMMANDS | S::HOST;
        let (source, source_access, destination, destination_access) = if after {
            (
                S::COPY,
                A::TRANSFER_WRITE,
                consumer,
                A::MEMORY_READ | A::MEMORY_WRITE | A::HOST_READ,
            )
        } else {
            (
                consumer,
                A::MEMORY_WRITE | A::HOST_WRITE,
                S::COPY,
                A::TRANSFER_WRITE,
            )
        };
        let buffers: Vec<_> = self
            .buffers
            .iter()
            .map(|barrier| {
                (*barrier)
                    .src_stage_mask(source)
                    .src_access_mask(source_access)
                    .dst_stage_mask(destination)
                    .dst_access_mask(destination_access)
            })
            .collect();
        // Distinct imported VkBuffers can alias the same guest pages. Their
        // memory dependency must cover the shared domain, not one handle.
        let memory = self.imported.then(|| {
            vk::MemoryBarrier2::default()
                .src_stage_mask(source)
                .src_access_mask(source_access)
                .dst_stage_mask(destination)
                .dst_access_mask(destination_access)
        });
        unsafe {
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default()
                    .buffer_memory_barriers(&buffers)
                    .memory_barriers(memory.as_slice()),
            );
        }
    }
}

pub(super) fn order_copies(device: &ash::Device, command: vk::CommandBuffer) {
    let memory = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::COPY)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE);
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&memory)),
        );
    }
}
