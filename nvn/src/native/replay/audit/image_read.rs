//! Explicitly requested GPU input observations, immediately before dispatch.
use super::{SAMPLE, hex};
use crate::native::replay::Executor;
use crate::native::{Error, Runtime, texture_layout as layout};
use vk::graphics::{ImageBinding, api as v};

struct Input {
    serial: u64,
    gpu: u64,
    format: v::Format,
    view_format: v::Format,
    extent: [u32; 3],
    level: u32,
    layer: u32,
    byte_len: u64,
}

impl Executor {
    /// This does not resolve/upload a texture again. The immutable typed view
    /// and the actual bound view ID must identify the same existing GPU image.
    fn audit_input(
        &self,
        runtime: &Runtime,
        shader: &shader::TranslatedShader,
        resource: &shader::Resource,
        element: u16,
        binding: &ImageBinding,
    ) -> Result<Input, Error> {
        let super::super::images::ResolvedImage::Registered(attached, _) =
            self.resolved_image(runtime, shader, resource, element, false)?
        else {
            return Err(Error::Unsupported(
                "native null sampled image has no backing bytes to inspect".into(),
            ));
        };
        let serial = attached.serial.value();
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let gpu = self.textures.get(&serial).ok_or(Error::Object(serial))?;
        if !gpu.views.values().any(|view| Some(view.id) == binding.view) {
            return Err(Error::Unsupported(
                "GPU audit bound view does not belong to resolved texture".into(),
            ));
        }
        let desc = texture.desc;
        let info = layout::format_info(desc.format)
            .map_err(|e| Error::Unsupported(format!("GPU audit input format: {e:?}")))?;
        let view = attached.view;
        let level = view
            .filter(|v| v.set_levels)
            .map_or(0, |v| u32::from(v.base_level));
        let levels = view
            .filter(|v| v.set_levels)
            .map_or(desc.level_count(), |v| u32::from(v.levels));
        let layer = view
            .filter(|v| v.set_layers)
            .map_or(0, |v| u32::from(v.min_layer));
        let layers = view
            .filter(|v| v.set_layers)
            .map_or(1, |v| u32::from(v.layers));
        if desc.target != 1
            || desc.samples > 1
            || info.depth
            || info.stencil
            || info.block.width != 1
            || info.block.height != 1
            || levels != 1
            || layers != 1
            || layer != 0
            || level >= desc.level_count()
            || view.is_some_and(|v| v.set_target && v.target != 1)
        {
            return Err(Error::Unsupported(format!(
                "GPU audit input requires single-mip single-layer 2D color view: desc={desc:?}, view={view:?}"
            )));
        }
        let format = info.format;
        let view_format = if let Some(view) = view.filter(|v| v.set_format) {
            layout::format_info(u32::from(view.format))
                .map_err(|e| Error::Unsupported(format!("GPU audit sampled view format: {e:?}")))?
                .format
        } else {
            format
        };
        let texel_bytes = match format {
            v::Format::R8_UNORM => 1,
            v::Format::R8G8_UNORM => 2,
            v::Format::R8G8B8A8_UNORM
            | v::Format::R8G8B8A8_SRGB
            | v::Format::B8G8R8A8_UNORM
            | v::Format::B8G8R8A8_SRGB
            | v::Format::A2B10G10R10_UNORM_PACK32
            | v::Format::B10G11R11_UFLOAT_PACK32
            | v::Format::R32_SFLOAT
            | v::Format::R32_UINT => 4,
            _ => {
                return Err(Error::Unsupported(format!(
                    "GPU audit input byte geometry unsupported: {format:?}"
                )));
            }
        };
        let extent = [
            desc.width.checked_shr(level).unwrap_or(0).max(1),
            desc.height.checked_shr(level).unwrap_or(0).max(1),
            1,
        ];
        let byte_len = u64::from(extent[0])
            .checked_mul(u64::from(extent[1]))
            .and_then(|n| n.checked_mul(texel_bytes))
            .ok_or(Error::Argument)?;
        Ok(Input {
            serial,
            gpu: gpu.id,
            format,
            view_format,
            extent,
            level,
            layer,
            byte_len,
        })
    }

    pub(in crate::native::replay) fn audit_compute_image_inputs(
        &mut self,
        runtime: &Runtime,
        program: u64,
        shader: &shader::TranslatedShader,
        bindings: &[ImageBinding],
    ) -> Result<(), Error> {
        if !self.audit.enabled() || self.audit.paired_compute.is_none() {
            return Ok(());
        }
        for resource in &shader.textures {
            for element in 0..resource.count.max(1) {
                if !self.audit.enabled() {
                    return Ok(());
                }
                let context = format!(
                    "pipeline={} program={program} shader={:?} set={} binding={} element={element}",
                    self.audit.pipeline, shader.cache_key, resource.set, resource.binding
                );
                let prepared: Result<_, Error> = (|| {
                    let binding = bindings
                        .iter()
                        .find(|b| {
                            b.binding == u32::from(resource.binding)
                                && b.element == u32::from(element)
                        })
                        .ok_or_else(|| {
                            Error::Unsupported("GPU audit sampled binding missing".into())
                        })?;
                    Ok((
                        binding.view.ok_or_else(|| {
                            Error::Unsupported(
                                "native null sampled image has no view to inspect".into(),
                            )
                        })?,
                        self.audit_input(runtime, shader, resource, element, binding)?,
                    ))
                })();
                let (view, input) = match prepared {
                    Ok(input) => input,
                    Err(error) => {
                        self.audit.line(format!(
                            "image-input {context} observation_unavailable={error:?}"
                        ));
                        continue;
                    }
                };
                let started = std::time::Instant::now();
                let bytes = match self
                    .gpu
                    .download_texture(input.gpu, input.level, input.layer)
                {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        self.audit.line(format!("image-input {context} view={view} serial={} gpu={} readback_failed={error:?}",input.serial,input.gpu));
                        return Err(Error::Renderer(error)
                            .context(format!("explicit GPU audit input readback {context}")));
                    }
                };
                let readback_us = started.elapsed().as_micros();
                if bytes.len() as u64 != input.byte_len {
                    return Err(Error::Unsupported(format!(
                        "GPU audit input byte length {} != {}: {context}",
                        bytes.len(),
                        input.byte_len
                    )));
                }
                let stats = channel_stats(input.format, &bytes);
                self.audit.line(format!("image-input {context} view={view} serial={} gpu={} allocation_format={:?} sampled_view_format={:?} extent={:?} level={} layer={} bytes={} readback_us={readback_us} raw_min={:?} raw_max={:?} prefix_hex={} raw_channel_stats={stats}",input.serial,input.gpu,input.format,input.view_format,input.extent,input.level,input.layer,bytes.len(),bytes.iter().min(),bytes.iter().max(),hex(&bytes[..bytes.len().min(SAMPLE)])));
            }
        }
        Ok(())
    }
}

fn channel_stats(format: v::Format, bytes: &[u8]) -> String {
    let channels = match format {
        v::Format::R8_UNORM => 1,
        v::Format::R8G8_UNORM => 2,
        _ => return "unavailable_for_this_format; raw_bytes_not_normalized_RGB".into(),
    };
    let mut out = Vec::new();
    for channel in 0..channels {
        let mut histogram = [0u64; 256];
        for &value in bytes.iter().skip(channel).step_by(channels) {
            histogram[usize::from(value)] += 1;
        }
        let occupied: Vec<_> = histogram
            .into_iter()
            .enumerate()
            .filter(|(_, n)| *n != 0)
            .collect();
        let mut ranked = occupied.clone();
        ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        ranked.truncate(4);
        out.push(format!(
            "channel={channel} min={:?} max={:?} dominant={ranked:?} histogram={occupied:?}",
            occupied.first().map(|p| p.0),
            occupied.last().map(|p| p.0)
        ));
    }
    out.join("; ")
}
