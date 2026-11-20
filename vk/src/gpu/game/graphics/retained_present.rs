//! Accept a native attachment without reading it back or importing a second device.
use super::{TextureSpec, retained_device::RetainedDevice};
use crate::GameRenderer;
use crate::{Error, PresentOutcome, PresentOverlay, PresentTimings};
use ash::vk;
impl GameRenderer {
    /// # Safety
    /// Source is mip 0, layer 0 of a single-sample colour image on this loan's
    /// graphics queue, in GENERAL with TRANSFER_SRC. Hold it and any optional
    /// copy destination through physical completion in `keep`. The observer
    /// may only record a read of this source and writes to private staging.
    pub unsafe fn present_retained_attachment<T: Send + 'static>(
        &mut self,
        loan: &RetainedDevice,
        source: vk::Image,
        keep: T,
        format: vk::Format,
        extent: vk::Extent3D,
        crop: vk::Rect2D,
        window: vk::Extent2D,
        overlay: Option<&PresentOverlay>,
        spacing: std::time::Duration,
        observe_source: impl FnOnce(vk::CommandBuffer),
        validate: impl FnOnce() -> Result<(), Error> + Send + 'static,
        publish: impl FnOnce(Result<PresentOutcome<PresentTimings>, Error>) -> Result<(), Error>
        + Send
        + 'static,
    ) -> Result<(), Error> {
        if !loan.belongs_to(self) || extent.depth != 1 {
            return Err(Error::Phase);
        }
        let id = self.graphics.vacant_texture_id().ok_or(Error::Memory)?;
        self.create_texture(
            id,
            &TextureSpec {
                format,
                extent,
                levels: 1,
                layers: 1,
                kind: vk::ImageType::TYPE_2D,
                view_kind: vk::ImageViewType::TYPE_2D,
                usage: vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST,
                view_formats: &[format],
            },
        )?;
        let dest = self.graphics.images[&id].handle;
        let command = self.transfer_recording_command()?;
        let color = vk::ImageAspectFlags::COLOR;
        super::command::image_barrier(
            &self.logical.device,
            command,
            source,
            color,
            1,
            1,
            vk::ImageLayout::GENERAL,
            vk::ImageLayout::GENERAL,
        );
        let access = self.texture_access(id, vk::PipelineStageFlags2::COPY, true);
        self.order_accesses(command, vec![access]);
        let sub = vk::ImageSubresourceLayers::default()
            .aspect_mask(color)
            .layer_count(1);
        unsafe {
            self.logical.device.cmd_copy_image(
                command,
                source,
                vk::ImageLayout::GENERAL,
                dest,
                vk::ImageLayout::GENERAL,
                &[vk::ImageCopy::default()
                    .src_subresource(sub)
                    .dst_subresource(sub)
                    .extent(extent)],
            );
        }
        observe_source(command);
        self.note_image_uses(command, [dest]);
        self.defer_release(move |_| drop(keep));
        self.finish_graphics()?;
        self.note_texture_write(id)?;
        self.graphics
            .images
            .get_mut(&id)
            .ok_or(Error::Missing)?
            .initialized[0] = color;
        self.handoff_on_host(
            id,
            crop,
            window,
            overlay,
            false,
            true,
            spacing,
            Some(Box::new(validate)),
            Box::new(publish),
        )
    }
}
