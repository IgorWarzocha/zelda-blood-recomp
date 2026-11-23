//! Copies of already executed FSR passes, private to an armed frame receipt.
use super::Upscaler;
use crate::Error;
use ash::vk;

impl Upscaler {
    /// Record a tightly packed RGBA16F MLSR output before RCAS, then the
    /// history color actually selected by prepass. The output is two planes
    /// of the full built output extent, in that order.
    ///
    /// # Safety
    /// The preceding record on this queue must have executed with sharpening
    /// enabled. No later resolve may precede this copy. The caller owns a
    /// separate TRANSFER_DST buffer of at least width * height * 16 bytes and
    /// its lifetime and host visibility through the command's completion.
    pub unsafe fn copy_quality_diagnostic(
        &self,
        command: vk::CommandBuffer,
        destination: vk::Buffer,
    ) -> Result<(), Error> {
        let built = self
            .built
            .as_ref()
            .filter(|built| built.frame_index != 0)
            .ok_or_else(|| Error::Record("no recorded FSR frame to observe".into()))?;
        let sources = ["mlsr", "reprojected"].map(|role| {
            built
                .image(role)
                .map(|image| image.image)
                .ok_or_else(|| Error::Record(format!("FSR diagnostic missing {role}")))
        });
        let [mlsr, reprojected] = sources;
        let images = [mlsr?, reprojected?];
        let device = self.gpu.device();
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let base = images.map(|image| {
            vk::ImageMemoryBarrier2::default()
                .image(image)
                .subresource_range(range)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        });
        let acquire = base.map(|b| {
            b.src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        });
        let retire_read = base.map(|b| {
            b.src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        });
        let bytes = u64::from(built.out_w) * u64::from(built.out_h) * 8;
        unsafe {
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().image_memory_barriers(&acquire),
            );
            for (plane, image) in images.into_iter().enumerate() {
                let region = vk::BufferImageCopy::default()
                    .buffer_offset(plane as u64 * bytes)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_extent(vk::Extent3D {
                        width: built.out_w,
                        height: built.out_h,
                        depth: 1,
                    });
                device.cmd_copy_image_to_buffer(
                    command,
                    image,
                    vk::ImageLayout::GENERAL,
                    destination,
                    &[region],
                );
            }
            device.cmd_pipeline_barrier2(
                command,
                &vk::DependencyInfo::default().image_memory_barriers(&retire_read),
            );
        }
        Ok(())
    }
}
