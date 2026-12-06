use crate::{Error, Recorder, Surface, TextureRegion, TextureView, commands::Op, texture::aspects};
use ash::vk;
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct TextureClear {
    pub surface: Surface,
    pub(crate) region: TextureRegion,
    pub(crate) value: vk::ClearValue,
}
impl TextureClear {
    pub(crate) fn matches_attachment_view(&self, view: &TextureView, area: vk::Rect2D) -> bool {
        let info = view.info();
        let img = &self.surface.0;
        self.region.extent[2] == 1
            && self.region.offset == [0; 3]
            && view.surface().0.handle == img.handle
            && info.format == img.info.format
            && info.swizzle == [vk::ComponentSwizzle::IDENTITY; 4]
            && info.levels.len() == 1
            && info.levels.start == self.region.level
            && info.layers.len() == 1
            && info.layers.start == self.region.layer
            && view.compressed_attachment_scale().is_none()
            && area.offset.x == 0
            && area.offset.y == 0
            && area.extent.width == self.region.extent[0]
            && area.extent.height == self.region.extent[1]
    }

    pub(crate) fn attachment_destination(&self) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
        use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
        if self.region.aspects == vk::ImageAspectFlags::COLOR {
            (P::COLOR_ATTACHMENT_OUTPUT, A::COLOR_ATTACHMENT_WRITE)
        } else {
            (
                P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
            )
        }
    }

    pub(crate) fn window_trace(&self) -> String {
        format!(
            " level={} layer={} extent={:?} aspects={:?} rgba_words={:08x?}",
            self.region.level,
            self.region.layer,
            self.region.extent,
            self.region.aspects,
            (self.region.aspects == vk::ImageAspectFlags::COLOR)
                .then(|| unsafe { self.value.color.uint32 }),
        )
    }
    pub(crate) fn footprint(&self, f: &mut crate::image_footprint::ImageFootprint) {
        use vk::ImageAspectFlags as A;
        for aspect in [A::COLOR, A::DEPTH, A::STENCIL] {
            if self.region.aspects.contains(aspect) {
                f.add(
                    &self.surface,
                    TextureRegion {
                        aspects: aspect,
                        ..self.region
                    },
                    false,
                    true,
                    true,
                );
            }
        }
    }
    pub(crate) fn encode(&self, cmd: vk::CommandBuffer) {
        let image = &self.surface.0;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(self.region.aspects)
            .base_mip_level(self.region.level)
            .level_count(1)
            .base_array_layer(self.region.layer)
            .layer_count(1);
        // Combined depth/stencil layouts may require both aspects in the
        // barrier. The clear and the overwrite proof still cover only the requested plane.
        image.barrier_range(
            cmd,
            false,
            vk::PipelineStageFlags2::CLEAR,
            vk::AccessFlags2::TRANSFER_WRITE,
            range.aspect_mask(aspects(image.format)),
        );
        let layout = vk::ImageLayout::GENERAL;
        unsafe {
            if self.region.aspects == vk::ImageAspectFlags::COLOR {
                image.ctx.vk.cmd_clear_color_image(
                    cmd,
                    image.handle,
                    layout,
                    &self.value.color,
                    &[range],
                );
            } else {
                image.ctx.vk.cmd_clear_depth_stencil_image(
                    cmd,
                    image.handle,
                    layout,
                    &self.value.depth_stencil,
                    &[range],
                );
            }
        }
    }
}

pub(crate) struct Clear {
    pub view: TextureView,
    pub(crate) area: vk::Rect2D,
    pub(crate) layers: u32,
    pub(crate) aspects: vk::ImageAspectFlags,
    pub(crate) value: vk::ClearValue,
}
impl Recorder<'_> {
    /// Transfer clear on the image's native format; view reinterpretation and
    /// rectangles must use the corresponding attachment instead.
    pub fn clear_texture(
        &mut self,
        surface: &Surface,
        region: TextureRegion,
        value: vk::ClearValue,
    ) -> Result<(), Error> {
        let i = &surface.0;
        let desc = i.info;
        if !Arc::ptr_eq(self.ctx, &i.ctx) {
            return Err(Error::WrongDevice);
        }
        if region.level >= desc.levels
            || region.layer >= desc.layers
            || region.aspects.is_empty()
            || !aspects(desc.format).contains(region.aspects)
            || region.offset != [0; 3]
            || region.extent != desc.extent.map(|n| (n >> region.level).max(1))
        {
            return Err(Error::Invalid("full texture clear subresource"));
        }
        if !desc.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
            || i.astc.is_some()
            || (region.aspects == vk::ImageAspectFlags::COLOR
                && !(1..=123).contains(&desc.format.as_raw())
                && desc.format != vk::Format::A4B4G4R4_UNORM_PACK16)
        {
            return Err(Error::Invalid("unsupported transfer clear format or usage"));
        }
        let value = if region.aspects.contains(vk::ImageAspectFlags::DEPTH) {
            if !(0.0..=1.0).contains(&unsafe { value.depth_stencil.depth }) {
                return Err(Error::Invalid(
                    "depth clear outside enabled Vulkan depth range",
                ));
            }
            value
        } else if region.aspects == vk::ImageAspectFlags::STENCIL {
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 0.0,
                    stencil: unsafe { value.depth_stencil.stencil },
                },
            }
        } else {
            value
        };
        self.ops.push(Op::ClearTexture(TextureClear {
            surface: surface.clone(),
            region,
            value,
        }));
        Ok(())
    }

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
        let [bw, bh] = view.compressed_attachment_scale().unwrap_or([1, 1]);
        for (offset, size, limit, step) in [
            (area.offset.x, area.extent.width, image.extent.width, bw),
            (area.offset.y, area.extent.height, image.extent.height, bh),
        ] {
            if offset < 0
                || u64::from(offset as u32) + u64::from(size)
                    > u64::from((limit >> level).max(1).div_ceil(step))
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
    pub(crate) fn window_trace(&self) -> String {
        format!(
            " area={:?} layers={} aspects={:?} rgba_words={:08x?}",
            self.area,
            self.layers,
            self.aspects,
            (self.aspects == vk::ImageAspectFlags::COLOR)
                .then(|| unsafe { self.value.color.uint32 }),
        )
    }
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
    pub(crate) fn destination(
        &self,
        predicated: bool,
    ) -> (vk::PipelineStageFlags2, vk::AccessFlags2) {
        use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};
        if self.aspects == vk::ImageAspectFlags::COLOR {
            (
                P::COLOR_ATTACHMENT_OUTPUT,
                A::COLOR_ATTACHMENT_WRITE
                    | if predicated {
                        A::COLOR_ATTACHMENT_READ
                    } else {
                        A::empty()
                    },
            )
        } else {
            (
                P::EARLY_FRAGMENT_TESTS | P::LATE_FRAGMENT_TESTS,
                A::DEPTH_STENCIL_ATTACHMENT_READ | A::DEPTH_STENCIL_ATTACHMENT_WRITE,
            )
        }
    }

    pub fn encode(&self, cmd: vk::CommandBuffer, gate: Option<&crate::predicate::Gate>) {
        let image = &self.view.surface().0;
        // A load-op clear executes even when conditional rendering disables
        // draws. Only the explicit clear-attachments command is predicated.
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(self.view.0.handle)
            .image_layout(vk::ImageLayout::GENERAL)
            .load_op(if gate.is_some() {
                vk::AttachmentLoadOp::LOAD
            } else {
                vk::AttachmentLoadOp::CLEAR
            })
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
            if let Some(gate) = gate {
                let attachment = [vk::ClearAttachment::default()
                    .aspect_mask(self.aspects)
                    .color_attachment(0)
                    .clear_value(self.value)];
                let bounds = [vk::ClearRect::default()
                    .rect(self.area)
                    .base_array_layer(0)
                    .layer_count(self.layers)];
                gate.execute(cmd, || {
                    image
                        .ctx
                        .vk
                        .cmd_clear_attachments(cmd, &attachment, &bounds)
                });
            }
            image.ctx.vk.cmd_end_rendering(cmd)
        }
    }
}
