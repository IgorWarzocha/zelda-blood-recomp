//! Render target geometry is decided from the retained NVN view once. Only
//! accepted native draws/clears produce texture content.
use super::{
    BootFault, fault,
    graphics::{GraphicsRead, Targets},
};
use crate::graphics::guest_memory::{PreparedTextureView, TextureBinding, TextureUsage};
use crate::graphics::guest_shaders::GraphicsInterface;
use crate::graphics::native_backend::Preparation as Device;
use nvn::{TextureView, abi as vk};
use std::sync::{Arc, OnceLock};

pub(super) struct Attachments {
    pub colors: nvn::ColorTargets,
    pub depth: Option<TextureView>,
    pub stencil: Option<TextureView>,
    extent: Option<[u32; 2]>,
    pub formats: Arc<[vk::Format]>,
    fragment_interface: OnceLock<Arc<GraphicsInterface>>,
    fragment_interface_alpha: OnceLock<Arc<GraphicsInterface>>,
    pub depth_format: vk::Format,
    pub stencil_format: vk::Format,
    pub samples: vk::SampleCountFlags,
}

impl Attachments {
    pub(super) fn fragment_interface(
        &self,
        alpha_test: bool,
        classify: impl FnOnce() -> Arc<GraphicsInterface>,
    ) -> &Arc<GraphicsInterface> {
        if alpha_test {
            self.fragment_interface_alpha.get_or_init(classify)
        } else {
            self.fragment_interface.get_or_init(classify)
        }
    }

    /// A shader format classification is not a native attachment or a byte
    /// observation. Leave all actual attachment faults at ordered geometry.
    pub(super) fn shader_formats(targets: &Targets) -> Result<Vec<vk::Format>, BootFault> {
        let mut bounds = None;
        targets
            .colors
            .iter()
            .map(|binding| {
                binding
                    .as_ref()
                    .map_or(Ok(vk::Format::UNDEFINED), |binding| {
                        Ok(prepare_color(binding, &mut bounds)?.info().format)
                    })
            })
            .collect()
    }

    pub fn get(device: &nvn::Preparation, targets: &Targets) -> Result<Arc<Self>, BootFault> {
        if let Some(hit) = targets.native.get() {
            return Ok(hit.clone());
        }
        let result = Arc::new(Self::realize(device, targets)?);
        // The retained preparation owner serializes this target product.
        let _ = targets.native.set(result.clone());
        Ok(result)
    }

    fn realize(device: &nvn::Preparation, attachments: &Targets) -> Result<Self, BootFault> {
        let mut bounds = None;
        let mut formats = Vec::with_capacity(attachments.colors.len());
        let mut colors = Vec::with_capacity(attachments.colors.len());
        for binding in attachments.colors.iter() {
            if let Some(binding) = binding {
                let image = prepare_color(binding, &mut bounds)?;
                formats.push(image.info().format);
                colors.push(Some(image.realize_prepared(device)?));
            } else {
                formats.push(vk::Format::UNDEFINED);
                colors.push(None);
            }
        }
        let mut depth = None;
        let mut stencil = None;
        let mut depth_format = vk::Format::UNDEFINED;
        let mut stencil_format = vk::Format::UNDEFINED;
        if let Some(binding) = &attachments.depth {
            let image = prepare(binding, &mut bounds)?;
            let aspects = image.info().aspects;
            let format = image.info().format;
            if !aspects.intersects(vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL) {
                return Err(fault(
                    "NVN depth-stencil attachment has no depth/stencil aspect",
                ));
            }
            let view = image.realize_prepared(device)?;
            if aspects.contains(vk::ImageAspectFlags::DEPTH) {
                depth_format = format;
                depth = Some(view.clone());
            }
            if aspects.contains(vk::ImageAspectFlags::STENCIL) {
                stencil_format = format;
                stencil = Some(view);
            }
        }
        let extent = bounds.map(|(extent, _)| extent);
        let samples = bounds.map_or(1, |(_, samples)| samples);
        Ok(Self {
            colors: nvn::ColorTargets::new(colors),
            depth,
            stencil,
            extent,
            formats: formats.into(),
            fragment_interface: OnceLock::new(),
            fragment_interface_alpha: OnceLock::new(),
            depth_format,
            stencil_format,
            samples: vk::SampleCountFlags::from_raw(samples),
        })
    }

    pub fn area(
        &self,
        graphics: &dyn GraphicsRead,
        caps: &nvn::GpuCaps,
    ) -> Result<vk::Rect2D, BootFault> {
        // Without attachments, dimensions belong to this draw's raster state,
        // not the retained target binding. Storage and vertex effects still run.
        let [width, height] = if let Some(extent) = self.extent {
            extent
        } else {
            let mut end = [1f64; 2];
            if graphics.viewport().is_none() && graphics.scissor().is_none() {
                return Err(fault(
                    "attachmentless NVN draw requires viewport or scissor",
                ));
            }
            if let Some([x, y, w, h]) = graphics.viewport() {
                if ![x, y, w, h].into_iter().all(f32::is_finite) || w <= 0. || h <= 0. {
                    return Err(fault("invalid attachmentless NVN viewport"));
                }
                end = [
                    end[0].max((f64::from(x) + f64::from(w)).ceil()),
                    end[1].max((f64::from(y) + f64::from(h)).ceil()),
                ];
            }
            if let Some([x, y, w, h]) = graphics.scissor() {
                if w < 0 || h < 0 {
                    return Err(fault("negative NVN scissor dimensions"));
                }
                end = [
                    end[0].max(f64::from(x) + f64::from(w)),
                    end[1].max(f64::from(y) + f64::from(h)),
                ];
            }
            if end[0] > f64::from(caps.limits.max_framebuffer_width)
                || end[1] > f64::from(caps.limits.max_framebuffer_height)
            {
                return Err(fault((
                    "attachmentless NVN draw exceeds device dimensions",
                    end,
                )));
            }
            end.map(|v| v as u32)
        };
        Ok(vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D { width, height },
        })
    }
}

fn prepare_color(
    binding: &TextureBinding,
    bounds: &mut Option<([u32; 2], u32)>,
) -> Result<PreparedTextureView, BootFault> {
    let image = prepare(binding, bounds)?;
    if image.info().aspects != vk::ImageAspectFlags::COLOR {
        return Err(fault("NVN color attachment is not a color image"));
    }
    Ok(image)
}

fn prepare(
    binding: &TextureBinding,
    bounds: &mut Option<([u32; 2], u32)>,
) -> Result<PreparedTextureView, BootFault> {
    let image = binding.prepare_view(TextureUsage::Attachment)?;
    let subresource = image.info();
    if subresource.levels.len() != 1 || subresource.layers.len() != 1 {
        return Err(fault(
            "NVN layered render attachments require layered native rendering",
        ));
    }
    let extent = image.extent;
    let samples = binding.desc.samples.max(1);
    match bounds {
        Some((dimensions, current_samples)) => {
            if samples != *current_samples {
                return Err(fault("NVN mixed attachment sample counts"));
            }
            for (output, limit) in dimensions.iter_mut().zip(extent) {
                *output = (*output).min(limit);
            }
        }
        None => *bounds = Some((extent, samples)),
    }
    Ok(image)
}
