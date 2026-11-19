//! Render target geometry is decided from the retained NVN view once. Only
//! accepted native draws/clears produce texture content.
use super::{BootFault, fault, graphics::Targets};
use crate::graphics::guest_memory::{PreparedTextureView, TextureBinding, TextureUsage};
use nvn::{Device, TextureView, abi as vk};
use std::sync::Arc;

pub(super) struct Attachments {
    pub colors: Arc<[Option<TextureView>]>,
    pub depth: Option<TextureView>,
    pub stencil: Option<TextureView>,
    pub extent: [u32; 2],
    pub formats: Box<[vk::Format]>,
    pub depth_format: vk::Format,
    pub stencil_format: vk::Format,
    pub samples: vk::SampleCountFlags,
}

impl Attachments {
    pub fn get(device: &mut Device, targets: &Targets) -> Result<Arc<Self>, BootFault> {
        if let Some(hit) = targets.native.get() {
            return Ok(hit.clone());
        }
        let result = Arc::new(Self::realize(device, targets)?);
        // The host device owner serializes materialization.
        let _ = targets.native.set(result.clone());
        Ok(result)
    }

    fn realize(device: &mut Device, attachments: &Targets) -> Result<Self, BootFault> {
        let mut bounds = None;
        let mut formats = Vec::with_capacity(attachments.colors.len());
        let mut colors = Vec::with_capacity(attachments.colors.len());
        for binding in attachments.colors.iter() {
            if let Some(binding) = binding {
                let image = prepare(binding, &mut bounds)?;
                if image.info().aspects != vk::ImageAspectFlags::COLOR {
                    return Err(fault("NVN color attachment is not a color image"));
                }
                formats.push(image.info().format);
                colors.push(Some(image.realize(device)?));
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
            let view = image.realize(device)?;
            if aspects.contains(vk::ImageAspectFlags::DEPTH) {
                depth_format = format;
                depth = Some(view.clone());
            }
            if aspects.contains(vk::ImageAspectFlags::STENCIL) {
                stencil_format = format;
                stencil = Some(view);
            }
        }
        let (extent, samples) =
            bounds.ok_or_else(|| fault("NVN draw without an attachment extent"))?;
        Ok(Self {
            colors: colors.into(),
            depth,
            stencil,
            extent,
            formats: formats.into(),
            depth_format,
            stencil_format,
            samples: vk::SampleCountFlags::from_raw(samples),
        })
    }

    pub fn area(&self) -> vk::Rect2D {
        vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D {
                width: self.extent[0],
                height: self.extent[1],
            },
        }
    }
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
    let level = subresource.levels.start;
    let mip = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
    let extent = [mip(binding.desc.width), mip(binding.desc.height)];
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
