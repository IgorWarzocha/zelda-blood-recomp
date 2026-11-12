//! Preserve each native sample at storage boundaries. Guest sample-grid GOBs
//! and Vulkan sample-major transfer planes are distinct layouts, not a resolve.
use super::*;

pub(super) fn sample_grid(samples: u32) -> Result<(usize, usize), Error> {
    match samples {
        2 => Ok((2, 1)),
        4 => Ok((2, 2)),
        8 => Ok((4, 2)),
        _ => Err(Error::Unsupported(format!(
            "native multisample count {samples}"
        ))),
    }
}

pub(super) fn aspects(info: layout::FormatInfo) -> Vec<v::ImageAspectFlags> {
    if info.depth && info.stencil {
        vec![v::ImageAspectFlags::DEPTH, v::ImageAspectFlags::STENCIL]
    } else if info.depth {
        vec![v::ImageAspectFlags::DEPTH]
    } else if info.stencil {
        vec![v::ImageAspectFlags::STENCIL]
    } else {
        vec![v::ImageAspectFlags::COLOR]
    }
}

pub(super) fn component(
    info: layout::FormatInfo,
    aspect: v::ImageAspectFlags,
) -> g::SampleComponent {
    if aspect == v::ImageAspectFlags::STENCIL {
        return g::SampleComponent::Uint;
    }
    if aspect == v::ImageAspectFlags::DEPTH {
        return g::SampleComponent::Float;
    }
    match crate::native::replay::answers::sampled_class(info.format) {
        shader::TEX_SAMPLE_UINT => g::SampleComponent::Uint,
        shader::TEX_SAMPLE_SINT => g::SampleComponent::Sint,
        _ => g::SampleComponent::Float,
    }
}

pub(super) fn grid_to_planes(
    description: layout::TexDesc,
    spec: g::SamplePlaneLayout,
    grid: &[u8],
) -> Result<Vec<u8>, Error> {
    let (sx, sy) = sample_grid(description.samples)?;
    let width = description.width as usize;
    let height = description.height as usize;
    let pixel = spec.texel_bytes as usize;
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(sx * sy))
        .and_then(|n| n.checked_mul(pixel))
        .ok_or(Error::Argument)?;
    if grid.len() != expected
        || spec.width != description.width
        || spec.height != description.height
        || spec.samples != description.samples
    {
        return Err(Error::Argument);
    }
    let mut out = vec![0; usize::try_from(spec.total_bytes).map_err(|_| Error::Argument)?];
    let stride = usize::try_from(spec.plane_stride).map_err(|_| Error::Argument)?;
    for sample in 0..sx * sy {
        for y in 0..height {
            for x in 0..width {
                let source = ((y * sy + sample / sx) * width * sx + x * sx + sample % sx) * pixel;
                let target = sample * stride + (y * width + x) * pixel;
                out.get_mut(target..target + pixel)
                    .ok_or(Error::Argument)?
                    .copy_from_slice(&grid[source..source + pixel]);
            }
        }
    }
    Ok(out)
}

pub(super) fn planes_to_grid(
    description: layout::TexDesc,
    spec: g::SamplePlaneLayout,
    planes: &[u8],
) -> Result<Vec<u8>, Error> {
    let (sx, sy) = sample_grid(description.samples)?;
    if planes.len() as u64 != spec.total_bytes
        || spec.width != description.width
        || spec.height != description.height
        || spec.samples != description.samples
    {
        return Err(Error::Argument);
    }
    let width = description.width as usize;
    let height = description.height as usize;
    let pixel = spec.texel_bytes as usize;
    let size = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(sx * sy))
        .and_then(|n| n.checked_mul(pixel))
        .ok_or(Error::Argument)?;
    let mut out = vec![0; size];
    let stride = usize::try_from(spec.plane_stride).map_err(|_| Error::Argument)?;
    for sample in 0..sx * sy {
        for y in 0..height {
            for x in 0..width {
                let source = sample * stride + (y * width + x) * pixel;
                let target = ((y * sy + sample / sx) * width * sx + x * sx + sample % sx) * pixel;
                out[target..target + pixel]
                    .copy_from_slice(planes.get(source..source + pixel).ok_or(Error::Argument)?);
            }
        }
    }
    Ok(out)
}

impl Executor {
    pub(in crate::native::replay::textures) fn record_multisample_image(
        &mut self,
        image: u64,
        description: layout::TexDesc,
        info: layout::FormatInfo,
        subresources: &std::collections::BTreeSet<(u32, u32)>,
    ) -> Result<
        (
            vk::RecordedBufferReadback,
            Vec<(u32, v::ImageAspectFlags, g::SamplePlaneLayout)>,
        ),
        Error,
    > {
        let mut buffers = Vec::new();
        let mut planes = Vec::new();
        let result = (|| {
            let mut requests = Vec::new();
            for &(layer, level) in subresources {
                if level != 0 || description.level_count() != 1 {
                    return Err(Error::Argument);
                }
                for aspect in aspects(info) {
                    let spec = self
                        .gpu
                        .texture_sample_planes(image, aspect)
                        .map_err(Error::Renderer)?;
                    let buffer = self.id()?;
                    self.gpu
                        .create_buffer(buffer, spec.total_bytes)
                        .map_err(Error::Renderer)?;
                    buffers.push(buffer);
                    self.gpu
                        .download_texture_samples(
                            image,
                            buffer,
                            0,
                            layer,
                            aspect,
                            component(info, aspect),
                        )
                        .map_err(Error::Renderer)?;
                    requests.push(vk::BufferReadback {
                        buffer,
                        offset: 0,
                        size: spec.total_bytes,
                    });
                    planes.push((layer, aspect, spec));
                }
            }
            self.gpu
                .record_buffer_readbacks(&requests)
                .map_err(Error::Renderer)
        })();
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for buffer in buffers {
                self.gpu.destroy_buffer(buffer).map_err(Error::Renderer)?;
            }
        }
        result.map(|ticket| (ticket, planes))
    }

    pub(in crate::native::replay::textures) fn upload_multisample_storage(
        &mut self,
        serial: u64,
        image: u64,
        description: layout::TexDesc,
        allocation: layout::Layout,
        info: layout::FormatInfo,
        source: std::sync::Arc<Vec<u8>>,
    ) -> Result<(), Error> {
        if description.level_count() != 1 || info.block.width != 1 || info.block.height != 1 {
            return Err(Error::Unsupported(
                "multisample storage cannot have mipmaps or compressed blocks".into(),
            ));
        }
        let mut transients = Vec::new();
        let result = (|| {
            if !self.clear_zero_texture(
                serial,
                image,
                description,
                allocation,
                info,
                false,
                &source,
            )? {
                for layer in 0..allocation.layers {
                    let geometry =
                        layout::level_geometry(&description, 0, layer).map_err(texture_error)?;
                    let size = u64::from(geometry.row_bytes) * u64::from(geometry.rows);
                    let mut grid = vec![0; usize::try_from(size).map_err(|_| Error::Argument)?];
                    layout::detile(
                        &description,
                        0,
                        layer,
                        &source,
                        &mut grid,
                        geometry.row_bytes as usize,
                    )
                    .map_err(texture_error)?;
                    let native = if info.depth && info.stencil {
                        let (depth, stencil) =
                            crate::native::replay::texels::split_depth_stencil(info, &grid)?;
                        vec![depth, stencil]
                    } else {
                        vec![crate::native::replay::texels::upload(info, grid)?]
                    };
                    for (aspect, grid) in aspects(info).into_iter().zip(native) {
                        let spec = self
                            .gpu
                            .texture_sample_planes(image, aspect)
                            .map_err(Error::Renderer)?;
                        let bytes = grid_to_planes(description, spec, &grid)?;
                        let (buffer, offset, _) = self.transient(&bytes, &mut transients)?;
                        self.gpu
                            .upload_texture_samples(
                                image,
                                buffer,
                                offset,
                                layer,
                                aspect,
                                component(info, aspect),
                            )
                            .map_err(Error::Renderer)?;
                    }
                }
            }
            let texture = self
                .textures
                .get_mut(&serial)
                .ok_or(Error::Object(serial))?;
            self.texture_cache.canonical_bytes -= texture.canonical_bytes;
            texture.canonical_bytes = source.len() as u64;
            self.texture_cache.canonical_bytes += texture.canonical_bytes;
            texture
                .shadow
                .lock()
                .map_err(|_| Error::Argument)?
                .replace(source, texture.image_generation);
            Ok(())
        })();
        if !result
            .as_ref()
            .is_err_and(|error: &Error| error.renderer_failure())
        {
            for id in transients {
                self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            }
        }
        result
    }
}
