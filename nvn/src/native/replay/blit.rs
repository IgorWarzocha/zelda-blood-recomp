use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::record::*;
use vk::graphics::api as v;

impl Executor {
    pub(super) fn blit_texture_region(
        &mut self,
        runtime: &DeviceSession,
        copy: &CopyTexture,
    ) -> Result<(), Error> {
        if copy.flags & !31 != 0 {
            return Err(Error::Argument);
        }
        // Bounds/subview/block alignment checks are shared with CPU texel access.
        runtime.validate_texture_region(copy.src.value(), copy.src_view, copy.src_region)?;
        runtime.validate_texture_region(copy.dst.value(), copy.dst_view, copy.dst_region)?;
        let (src, source_offsets) =
            self.blit_view(runtime, copy.src, copy.src_view, copy.src_region)?;
        let (dst, mut destination_offsets) =
            self.blit_view(runtime, copy.dst, copy.dst_view, copy.dst_region)?;
        if copy.flags & 4 != 0 {
            let [a, b] = &mut destination_offsets;
            std::mem::swap(&mut a.x, &mut b.x);
        }
        if copy.flags & 8 != 0 {
            let [a, b] = &mut destination_offsets;
            std::mem::swap(&mut a.y, &mut b.y);
        }
        if copy.flags & 16 != 0 {
            let texture = runtime
                .shared
                .textures
                .get(&copy.dst.value())
                .ok_or(Error::Object(copy.dst.value()))?;
            if texture.desc.target != 2 {
                return Err(Error::Unsupported("mirrored array-layer copy".into()));
            }
            let [a, b] = &mut destination_offsets;
            std::mem::swap(&mut a.z, &mut b.z);
        }
        runtime.pending_texture_write(dst.serial.value())?;
        let (source, _, _) = self.resolve_texture_view(runtime, src, false, true)?;
        let (destination, _, _) = self.resolve_texture_view(runtime, dst, false, true)?;
        let mut written = dst;
        if runtime
            .shared
            .textures
            .get(&dst.serial.value())
            .ok_or(Error::Object(dst.serial.value()))?
            .desc
            .target
            == 2
        {
            let view = written.view.as_mut().ok_or(Error::Argument)?;
            view.min_layer = u16::try_from(copy.dst_region.z).map_err(|_| Error::Argument)?;
            view.layers = u16::try_from(copy.dst_region.depth).map_err(|_| Error::Argument)?;
            view.set_layers = true;
        }
        self.gpu
            .blit_texture(
                source,
                destination,
                source_offsets,
                destination_offsets,
                copy.flags & 1 != 0,
            )
            .map_err(Error::Renderer)?;
        self.texture_written(runtime, written)
    }

    fn blit_view(
        &self,
        runtime: &DeviceSession,
        serial: TextureSerial,
        view: Option<TextureView>,
        r: CopyRegion,
    ) -> Result<(AttachedTexture, [v::Offset3D; 2]), Error> {
        let texture = runtime
            .shared
            .textures
            .get(&serial.value())
            .ok_or(Error::Object(serial.value()))?;
        let info = crate::native::texture_layout::format_info(texture.desc.format)
            .map_err(|e| Error::Unsupported(format!("blit format: {e:?}")))?;
        if info.block.width != 1 || info.block.height != 1 {
            return Err(Error::Unsupported(
                "compressed destination/source blit".into(),
            ));
        }
        let mut view = view.unwrap_or(TextureView {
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
        if !view.set_levels {
            view.base_level = 0;
        }
        view.levels = 1;
        view.set_levels = true;
        let volume = texture.desc.target == 2;
        if !volume {
            view.min_layer = if view.set_layers { view.min_layer } else { 0 };
            view.min_layer = view
                .min_layer
                .checked_add(u16::try_from(r.z).map_err(|_| Error::Argument)?)
                .ok_or(Error::Argument)?;
            view.layers = u16::try_from(r.depth).map_err(|_| Error::Argument)?;
            view.set_layers = true;
        }
        let z = if volume { r.z } else { 0 };
        let depth = if volume { r.depth } else { 1 };
        Ok((
            AttachedTexture {
                serial,
                view: Some(view),
            },
            [
                v::Offset3D { x: r.x, y: r.y, z },
                v::Offset3D {
                    x: r.x.checked_add(r.width).ok_or(Error::Argument)?,
                    y: r.y.checked_add(r.height).ok_or(Error::Argument)?,
                    z: z.checked_add(depth).ok_or(Error::Argument)?,
                },
            ],
        ))
    }
}
