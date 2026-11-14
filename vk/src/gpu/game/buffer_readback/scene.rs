//! Scene validation uses the ordinary immutable physical-completion ticket.
use super::*;

impl GameRenderer {
    /// The scene context retains the private source buffer through this body's
    /// completion. It copies the verdict now, before slot reuse can change it.
    pub(in crate::gpu::game) fn record_scene_status(
        &mut self,
        source: vk::Buffer,
        offset: u64,
    ) -> Result<RecordedBufferReadback, Error> {
        let staging = self.pooled_buffer(Kind::Readback, 4)?;
        let result = (|| {
            let command = self.recording_command()?;
            self.order_accesses(
                command,
                vec![super::super::dependencies::Access::private_buffer_range(
                    source,
                    offset,
                    4,
                    vk::PipelineStageFlags2::COPY,
                    false,
                )],
            );
            unsafe {
                self.logical.device.cmd_copy_buffer(
                    command,
                    source,
                    staging.buffer,
                    &[vk::BufferCopy::default().src_offset(offset).size(4)],
                );
                self.logical.device.cmd_pipeline_barrier2(
                    command,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&[
                        vk::BufferMemoryBarrier2::default()
                            .src_stage_mask(vk::PipelineStageFlags2::COPY)
                            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                            .dst_access_mask(vk::AccessFlags2::HOST_READ)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .buffer(staging.buffer)
                            .offset(0)
                            .size(4),
                    ]),
                );
            }
            self.record_operation()?;
            self.recorded().ok_or(Error::Phase)
        })();
        // Even an error after recording must keep staging alive for teardown.
        let storage = Arc::new(Storage {
            buffer: Mutex::new(Some(staging)),
            lifetime: self.lifetime.clone(),
        });
        let retained = storage.clone();
        self.defer_release(move |_| drop(retained));
        Ok(RecordedBufferReadback {
            storage,
            recorded: result?,
            ranges: vec![(0, 4)],
            evidence: None,
        })
    }
}
