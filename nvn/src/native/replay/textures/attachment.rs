use super::*;
use crate::native::DeviceSession;
mod probe;
impl Executor {
    pub(in super::super) fn attachment(
        &mut self,
        runtime: &DeviceSession,
        attached: &AttachedTexture,
    ) -> Result<super::super::graphics::Attachment, Error> {
        self.attachment_with_access(runtime, attached, false)
    }

    pub(in crate::native::replay) fn clear_attachment(
        &mut self,
        runtime: &DeviceSession,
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
        runtime: &DeviceSession,
        attached: &AttachedTexture,
        overwrite: bool,
    ) -> Result<super::super::graphics::Attachment, Error> {
        let texture = runtime
            .shared
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        let (attached, _, aspect) = attachment_metadata(*attached, texture.desc)?;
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

    pub(in crate::native::replay) fn native_attachment_format(
        &self,
        runtime: &DeviceSession,
        attached: AttachedTexture,
    ) -> Result<(v::Format, v::ImageAspectFlags), Error> {
        let texture = runtime
            .shared
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        let (_, format, aspect) = attachment_metadata(attached, texture.desc)?;
        Ok((format, aspect))
    }
}

fn attachment_metadata(
    attached: AttachedTexture,
    desc: layout::TexDesc,
) -> Result<(AttachedTexture, v::Format, v::ImageAspectFlags), Error> {
    let mut attached = attachment_write(attached);
    let mut view = attached.view.ok_or(Error::Argument)?;
    let selected = layout::format_info(if view.set_format {
        u32::from(view.format)
    } else {
        desc.format
    })
    .map_err(texture_error)?;
    let aspect = if selected.depth {
        v::ImageAspectFlags::DEPTH
            | if selected.stencil {
                v::ImageAspectFlags::STENCIL
            } else {
                v::ImageAspectFlags::empty()
            }
    } else if selected.stencil {
        v::ImageAspectFlags::STENCIL
    } else {
        v::ImageAspectFlags::COLOR
    };
    raw_block_color_attachment(&mut view, desc)?;
    let format = if (0x79..=0x94).contains(&desc.format) {
        if view.set_format && u32::from(view.format) != desc.format {
            return Err(Error::Unsupported(
                "ASTC view format reinterpretation".into(),
            ));
        }
        if desc.format >= 0x87 {
            v::Format::R8G8B8A8_SRGB
        } else {
            v::Format::R8G8B8A8_UNORM
        }
    } else {
        layout::format_info(if view.set_format {
            u32::from(view.format)
        } else {
            desc.format
        })
        .map_err(texture_error)?
        .format
    };
    attached.view = Some(view);
    Ok((attached, format, aspect))
}

// BC render targets address raw block bits through equal-sized integer texels.
fn raw_block_color_attachment(
    view: &mut crate::record::TextureView,
    desc: layout::TexDesc,
) -> Result<(), Error> {
    if !matches!(desc.target, 1 | 4 | 5 | 6 | 7 | 8 | 9) || (0x79..=0x94).contains(&desc.format) {
        return Ok(());
    }
    let storage = layout::format_info(desc.format).map_err(texture_error)?;
    if storage.block.width != 4 || storage.block.height != 4 {
        return Ok(());
    }
    let selected = layout::format_info(if view.set_format {
        u32::from(view.format)
    } else {
        desc.format
    })
    .map_err(texture_error)?;
    if selected.block.width == 1 && selected.block.height == 1 {
        return Ok(());
    }
    if selected.block.width != 4
        || selected.block.height != 4
        || selected.block.bytes != storage.block.bytes
    {
        return Err(Error::Unsupported(
            "incompatible compressed attachment view".into(),
        ));
    }
    view.format = match storage.block.bytes {
        8 => 0x20,
        16 => 0x23,
        _ => return Err(Error::Unsupported("compressed block byte size".into())),
    };
    view.set_format = true;
    Ok(())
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
