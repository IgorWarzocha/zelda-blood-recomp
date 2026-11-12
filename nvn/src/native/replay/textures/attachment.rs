use super::*;
impl Executor {
    pub(in super::super) fn attachment(
        &mut self,
        runtime: &Runtime,
        attached: &AttachedTexture,
    ) -> Result<super::super::graphics::Attachment, Error> {
        self.attachment_with_access(runtime, attached, false)
    }

    pub(in crate::native::replay) fn clear_attachment(
        &mut self,
        runtime: &Runtime,
        attached: &AttachedTexture,
        aspects: v::ImageAspectFlags,
    ) -> Result<
        (
            super::super::graphics::Attachment,
            Option<resident::ClearOverwrite>,
        ),
        Error,
    > {
        let attached = attachment_write(*attached);
        let clear = self
            .prepare_clear_overwrite(runtime, attached, aspects)?
            .into_plan();
        let view = self.attachment_with_access(runtime, &attached, clear.is_some())?;
        Ok((view, clear))
    }

    fn attachment_with_access(
        &mut self,
        runtime: &Runtime,
        attached: &AttachedTexture,
        overwrite: bool,
    ) -> Result<super::super::graphics::Attachment, Error> {
        let attached = attachment_write(*attached);
        let view = attached.view.ok_or(Error::Argument)?;
        let texture = runtime
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        let format = layout::format_info(if view.set_format {
            u32::from(view.format)
        } else {
            texture.desc.format
        })
        .map_err(texture_error)?;
        let aspect = if format.depth {
            v::ImageAspectFlags::DEPTH
                | if format.stencil {
                    v::ImageAspectFlags::STENCIL
                } else {
                    v::ImageAspectFlags::empty()
                }
        } else if format.stencil {
            v::ImageAspectFlags::STENCIL
        } else {
            v::ImageAspectFlags::COLOR
        };
        let (view, format, extent) = if overwrite {
            self.clear_texture_view(runtime, attached)?
        } else {
            self.resolve_texture_view(runtime, attached, false, true)?
        };
        Ok(super::super::graphics::Attachment {
            view,
            format,
            extent: v::Extent2D {
                width: extent.width,
                height: extent.height,
            },
            aspect,
        })
    }
}

/// Bookkeeping uses exactly the mip/layer selection submitted by attachment().
pub(in crate::native) fn attachment_write(attached: AttachedTexture) -> AttachedTexture {
    let mut attached = attached;
    let mut view = attached.view.unwrap_or(crate::record::TextureView {
        base_level: 0,
        levels: 1,
        min_layer: 0,
        layers: 1,
        format: 0,
        target: 0,
        swizzle: [2, 3, 4, 5],
        depth_stencil_mode: 0,
        set_levels: false,
        set_layers: false,
        set_format: false,
        set_target: false,
        set_swizzle: false,
        set_depth_stencil_mode: false,
    });
    view.set_levels = true;
    view.levels = 1;
    view.set_layers = true;
    view.layers = 1;
    attached.view = Some(view);
    attached
}
