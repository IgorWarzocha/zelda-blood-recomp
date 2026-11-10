use super::{Attachment, Error, Executor, Runtime, state::Snapshot};
use crate::record::*;
use vk::graphics::{self as g, api as v};

pub(super) struct Targets {
    pub colors: Vec<g::ColorTarget>,
    pub color_formats: Vec<v::Format>,
    pub depth: Option<g::DepthTarget>,
    pub depth_format: v::Format,
    pub stencil_format: v::Format,
    pub area: v::Rect2D,
    pub written: Vec<AttachedTexture>,
}
impl Executor {
    pub(super) fn graphics_targets(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
    ) -> Result<Targets, Error> {
        let targets = state
            .targets
            .as_ref()
            .ok_or_else(|| Error::Unsupported("NVN draw without render target state".into()))?;
        let mut out = Targets {
            colors: Vec::new(),
            color_formats: Vec::new(),
            depth: None,
            depth_format: v::Format::UNDEFINED,
            stencil_format: v::Format::UNDEFINED,
            area: v::Rect2D::default(),
            written: Vec::new(),
        };
        let mut extent = None;
        for (slot, attached) in targets
            .color
            .iter()
            .take(targets.count as usize)
            .enumerate()
        {
            let Some(attached) = *attached else {
                out.colors.push(g::ColorTarget {
                    view: None,
                    clear: None,
                });
                out.color_formats.push(v::Format::UNDEFINED);
                continue;
            };
            runtime.pending_texture_write(attached.serial.value())?;
            let resolved = self.attachment(runtime, &attached).map_err(|error| {
                if error.replay_dependency().is_none() {
                    eprintln!("nvn.draw_failure operation=resolve-color-attachment slot={slot} attachment={attached:?} error={error:?}");
                }
                error
            })?;
            if resolved.aspect != v::ImageAspectFlags::COLOR {
                return Err(Error::Argument);
            }
            common_extent(&mut extent, &resolved)?;
            out.colors.push(g::ColorTarget {
                view: Some(resolved.view),
                clear: None,
            });
            out.color_formats.push(resolved.format);
            out.written
                .push(super::super::textures::attachment_write(attached));
        }
        if let Some(attached) = targets.depth {
            runtime.pending_texture_write(attached.serial.value())?;
            let resolved = self.attachment(runtime, &attached).map_err(|error| {
                if error.replay_dependency().is_none() {
                    eprintln!("nvn.draw_failure operation=resolve-depth-stencil-attachment attachment={attached:?} error={error:?}");
                }
                error
            })?;
            common_extent(&mut extent, &resolved)?;
            if resolved.aspect.contains(v::ImageAspectFlags::DEPTH) {
                out.depth_format = resolved.format;
            }
            if resolved.aspect.contains(v::ImageAspectFlags::STENCIL) {
                out.stencil_format = resolved.format;
            }
            if resolved.aspect == v::ImageAspectFlags::COLOR {
                return Err(Error::Argument);
            }
            out.depth = Some(g::DepthTarget {
                view: resolved.view,
                clear: None,
            });
            out.written
                .push(super::super::textures::attachment_write(attached));
        }
        out.area.extent =
            extent.ok_or_else(|| Error::Unsupported("NVN attachmentless render pass".into()))?;
        Ok(out)
    }

    pub(super) fn graphics_clear_color(
        &mut self,
        runtime: &Runtime,
        clear: &ClearColor,
    ) -> Result<(), Error> {
        if clear.mask == 0 {
            return Ok(());
        }
        if clear.mask != 15 {
            return Err(Error::Unsupported(
                "NVN masked color attachment clear".into(),
            ));
        }
        let targets =
            self.graphics.snapshot.targets.as_ref().ok_or_else(|| {
                Error::Unsupported("NVN color clear without render targets".into())
            })?;
        let index = usize::try_from(clear.index)
            .ok()
            .filter(|&n| n < targets.count as usize)
            .ok_or(Error::Argument)?;
        let attached = targets.color[index]
            .ok_or_else(|| Error::Unsupported("NVN clear of missing color attachment".into()))?;
        runtime.pending_texture_write(attached.serial.value())?;
        let resolved = self.attachment(runtime, &attached)?;
        self.gpu
            .clear_color(resolved.view, clear.rgba)
            .map_err(Error::Renderer)?;
        self.texture_written(runtime, super::super::textures::attachment_write(attached))
    }

    pub(super) fn graphics_clear_depth(
        &mut self,
        runtime: &Runtime,
        clear: &ClearDepthStencil,
    ) -> Result<(), Error> {
        let stencil_mask = clear.stencil_mask as u32 & 255;
        if clear.depth_mask == 0 && stencil_mask == 0 {
            return Ok(());
        }
        if stencil_mask != 0 && stencil_mask != 255 {
            return Err(Error::Unsupported(
                "NVN masked stencil attachment clear".into(),
            ));
        }
        let attached = self
            .graphics
            .snapshot
            .targets
            .as_ref()
            .and_then(|t| t.depth)
            .ok_or_else(|| {
                Error::Unsupported("NVN depth/stencil clear without attachment".into())
            })?;
        runtime.pending_texture_write(attached.serial.value())?;
        let resolved = self.attachment(runtime, &attached)?;
        self.gpu
            .clear_depth_stencil(
                resolved.view,
                (clear.depth_mask != 0).then_some(clear.depth),
                (stencil_mask != 0).then_some(clear.stencil as u32),
            )
            .map_err(Error::Renderer)?;
        self.texture_written(runtime, super::super::textures::attachment_write(attached))
    }
}
fn common_extent(extent: &mut Option<v::Extent2D>, target: &Attachment) -> Result<(), Error> {
    *extent = Some(match *extent {
        None => target.extent,
        Some(e) => v::Extent2D {
            width: e.width.min(target.extent.width),
            height: e.height.min(target.extent.height),
        },
    });
    Ok(())
}
