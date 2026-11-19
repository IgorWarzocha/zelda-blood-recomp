use crate::{Error, Recorder, TextureView, commands::Op};
use ash::vk;
use std::sync::Arc;
pub(crate) struct Clear {
    pub view: TextureView,
    area: vk::Rect2D,
    layers: u32,
    aspects: vk::ImageAspectFlags,
    value: vk::ClearValue,
}
impl Recorder<'_> {
    /// Clear a selected attachment rectangle, preserving pixels outside it.
    pub fn clear_attachment(
        &mut self,
        view: &TextureView,
        area: vk::Rect2D,
        layers: u32,
        aspects: vk::ImageAspectFlags,
        value: vk::ClearValue,
    ) -> Result<(), Error> {
        let image = &view.surface().0;
        if !Arc::ptr_eq(self.ctx, &image.ctx) {
            return Err(Error::WrongDevice);
        }
        let info = view.info();
        let level = info.levels.start;
        if aspects.is_empty()
            || !info.aspects.contains(aspects)
            || info.levels.len() != 1
            || layers == 0
            || layers as usize > info.layers.len()
        {
            return Err(Error::Invalid("clear attachment subresource"));
        }
        let required = if aspects == vk::ImageAspectFlags::COLOR {
            vk::ImageUsageFlags::COLOR_ATTACHMENT
        } else {
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
        };
        if !info.usage.contains(required) {
            return Err(Error::Invalid("clear requires attachment view"));
        }
        for (offset, size, limit) in [
            (area.offset.x, area.extent.width, image.extent.width),
            (area.offset.y, area.extent.height, image.extent.height),
        ] {
            if offset < 0
                || u64::from(offset as u32) + u64::from(size) > u64::from((limit >> level).max(1))
            {
                return Err(Error::Invalid("clear rectangle outside attachment"));
            }
        }
        if area.extent.width != 0 && area.extent.height != 0 {
            self.ops.push(Op::Clear(Arc::new(Clear {
                view: view.clone(),
                area,
                layers,
                aspects,
                value,
            })))
        }
        Ok(())
    }
}
impl Clear {
    pub(crate) fn footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
        f.view(
            &self.view,
            Some(self.area),
            self.layers,
            self.aspects,
            true,
            true,
        )
    }
    pub fn encode(&self, cmd: vk::CommandBuffer) {
        let image = &self.view.surface().0;
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(self.view.0.handle)
            .image_layout(vk::ImageLayout::GENERAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(self.value);
        let mut rendering = vk::RenderingInfo::default()
            .render_area(self.area)
            .layer_count(self.layers);
        if self.aspects.contains(vk::ImageAspectFlags::COLOR) {
            rendering = rendering.color_attachments(std::slice::from_ref(&attachment));
        }
        if self.aspects.contains(vk::ImageAspectFlags::DEPTH) {
            rendering = rendering.depth_attachment(&attachment);
        }
        if self.aspects.contains(vk::ImageAspectFlags::STENCIL) {
            rendering = rendering.stencil_attachment(&attachment);
        }
        unsafe {
            image.ctx.vk.cmd_begin_rendering(cmd, &rendering);
            image.ctx.vk.cmd_end_rendering(cmd)
        }
    }
}
