use super::{Error, Executor, Runtime};
use crate::record::*;
mod image_copy;
mod resident;

impl Executor {
    pub(super) fn transfer_command(
        &mut self,
        runtime: &Runtime,
        body: &Body,
    ) -> Result<bool, Error> {
        match body {
            Body::CopyStride(stride) => {
                *self
                    .copy_strides
                    .get_mut(stride.image as usize)
                    .ok_or(Error::Argument)? =
                    u64::try_from(stride.stride).map_err(|_| Error::Argument)?;
            }
            Body::CopyB2T(copy) => {
                transfer_flags(copy.flags)?;
                if self.resident_texture_buffer_copy(
                    runtime,
                    copy.texture,
                    copy.view,
                    copy.region,
                    copy.source.value(),
                    true,
                )? {
                    return Ok(true);
                }
                self.transfer_texture_cpu_write_boundary(runtime, copy.texture.value())?;
                runtime.pending_texture_write(copy.texture.value())?;
                self.materialize_transfer_texture(runtime, copy.texture.value())?;
                self.materialize_transfer_buffer(
                    runtime,
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.source.value(),
                )?;
                runtime.copy_texture_buffer(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    super::super::texture_region::Buffer::Gpu(copy.source.value()),
                    self.copy_strides[0],
                    self.copy_strides[1],
                    true,
                )?;
            }
            Body::CopyT2B(copy) => {
                transfer_flags(copy.flags)?;
                if self.resident_texture_buffer_copy(
                    runtime,
                    copy.texture,
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                    false,
                )? {
                    return Ok(true);
                }
                for (address, size) in runtime.texture_copy_buffer_ranges(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                    self.copy_strides[0],
                    self.copy_strides[1],
                )? {
                    self.buffer_cpu_write_address(runtime, address, size)?;
                    runtime.pending_gpu_spans(&runtime.gpu_spans(address, size)?)?;
                }
                self.materialize_transfer_texture(runtime, copy.texture.value())?;
                self.materialize_transfer_buffer(
                    runtime,
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    copy.destination.value(),
                )?;
                runtime.copy_texture_buffer(
                    copy.texture.value(),
                    copy.view,
                    copy.region,
                    super::super::texture_region::Buffer::Gpu(copy.destination.value()),
                    self.copy_strides[0],
                    self.copy_strides[1],
                    false,
                )?;
            }
            Body::CopyT2T(copy) => {
                runtime.pending_texture_write(copy.dst.value())?;
                let src = runtime
                    .textures
                    .get(&copy.src.value())
                    .ok_or(Error::Object(copy.src.value()))?;
                let dst = runtime
                    .textures
                    .get(&copy.dst.value())
                    .ok_or(Error::Object(copy.dst.value()))?;
                if copy.flags & !2 != 0
                    || src.desc.format != dst.desc.format
                    || copy.src_region.width != copy.dst_region.width
                    || copy.src_region.height != copy.dst_region.height
                    || copy.src_region.depth != copy.dst_region.depth
                {
                    self.blit_texture_region(runtime, copy)?;
                } else {
                    if self.resident_texture_copy(runtime, copy)? {
                        return Ok(true);
                    }
                    self.transfer_texture_cpu_write_boundary(runtime, copy.dst.value())?;
                    self.begin_source_observation(runtime);
                    self.materialize_transfer_texture(runtime, copy.src.value())?;
                    self.materialize_transfer_texture(runtime, copy.dst.value())?;
                    let region = runtime.texture_region(
                        copy.src.value(),
                        copy.src_view,
                        copy.src_region,
                        None,
                    )?;
                    runtime.texture_region(
                        copy.dst.value(),
                        copy.dst_view,
                        copy.dst_region,
                        Some(&region.bytes),
                    )?;
                }
            }
            Body::ClearTex(clear) => {
                self.materialize_transfer_texture(runtime, clear.texture.value())?;
                self.clear_texture_region(runtime, clear)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn materialize_transfer_texture(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|e| Error::Unsupported(format!("texture transfer layout: {e:?}")))?
            .size;
        // texture_region reads/preserves the entire tiled allocation even for
        // a partial texel operation. Include aliases of those actual bytes,
        // but never unrelated images or neighbours sharing a mapping page.
        self.materialize_texture_address(runtime, texture.storage, size)
    }

    fn transfer_texture_cpu_write_boundary(
        &self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|e| Error::Unsupported(format!("texture transfer layout: {e:?}")))?
            .size;
        self.buffer_cpu_write_address(runtime, texture.storage, size)
    }

    fn materialize_transfer_buffer(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        view: Option<TextureView>,
        region: CopyRegion,
        address: u64,
    ) -> Result<(), Error> {
        for (address, size) in runtime.texture_copy_buffer_ranges(
            serial,
            view,
            region,
            address,
            self.copy_strides[0],
            self.copy_strides[1],
        )? {
            // Source reads need newest bytes; destination partial writes need
            // the old owner's untouched bytes canonical before mutation.
            self.materialize_texture_address(runtime, address, size)?;
        }
        Ok(())
    }

    fn clear_texture_region(
        &mut self,
        runtime: &Runtime,
        clear: &ClearTexture,
    ) -> Result<(), Error> {
        if clear.mask == 0 {
            return Ok(());
        }
        if clear.mask & 15 != 15 {
            return Err(Error::Unsupported("masked texture clear".into()));
        }
        runtime.pending_texture_write(clear.texture.value())?;
        let texture = runtime
            .textures
            .get(&clear.texture.value())
            .ok_or(Error::Object(clear.texture.value()))?;
        // Validate all coordinates against native subresource geometry first.
        runtime.texture_region(clear.texture.value(), clear.view, clear.region, None)?;
        let desc = texture.desc;
        let level = clear
            .view
            .filter(|v| v.set_levels)
            .map_or(0, |v| u32::from(v.base_level));
        let r = clear.region;
        if r.x != 0
            || r.y != 0
            || r.width as u32 != (desc.width >> level).max(1)
            || r.height as u32
                != if matches!(desc.target, 0 | 3) {
                    1
                } else {
                    (desc.height >> level).max(1)
                }
            || (desc.target == 2 && (r.z != 0 || r.depth as u32 != (desc.depth >> level).max(1)))
        {
            return Err(Error::Unsupported("partial texture clear".into()));
        }
        let mut view = clear.view.unwrap_or(TextureView {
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
        view.base_level = u8::try_from(level).map_err(|_| Error::Argument)?;
        view.levels = 1;
        view.set_levels = true;
        if desc.target != 2 {
            view.min_layer = if view.set_layers { view.min_layer } else { 0 };
            view.min_layer = view
                .min_layer
                .checked_add(u16::try_from(r.z).map_err(|_| Error::Argument)?)
                .ok_or(Error::Argument)?;
            view.layers = u16::try_from(r.depth).map_err(|_| Error::Argument)?;
            view.set_layers = true;
        }
        let attached = AttachedTexture {
            serial: clear.texture,
            view: Some(view),
        };
        let (id, _, _) = self.resolve_texture_view(runtime, attached, false, true)?;
        let info = crate::native::texture_layout::format_info(desc.format)
            .map_err(|e| Error::Unsupported(format!("clear format: {e:?}")))?;
        if info.depth || info.stencil {
            let words = match clear.color {
                ClearTexel::Float(f) => f.map(f32::to_bits),
                ClearTexel::Uint(u) => u,
            };
            self.gpu
                .clear_depth_stencil(
                    id,
                    info.depth.then(|| f32::from_bits(words[0])),
                    info.stencil.then_some(words[usize::from(info.depth)]),
                )
                .map_err(Error::Renderer)?;
        } else {
            match clear.color {
                ClearTexel::Float(f) => self.gpu.clear_color(id, f),
                ClearTexel::Uint(u) => self.gpu.clear_color_uint(id, u),
            }
            .map_err(Error::Renderer)?;
        }
        self.texture_written(runtime, attached)
    }
}

fn transfer_flags(flags: i32) -> Result<(), Error> {
    // ENGINE_2D changes scheduling, not the copied bytes in a serial executor.
    if flags & !2 != 0 {
        return Err(Error::Unsupported(format!("texture copy flags {flags:#x}")));
    }
    Ok(())
}
