use super::{Attachment, Error, Executor, state::Snapshot};
use crate::native::DeviceSession;
use crate::record::*;
use vk::graphics::{self as g, api as v};

pub(super) struct Targets<'a> {
    pub colors: Vec<g::ColorTarget>,
    pub color_formats: Vec<v::Format>,
    pub depth: Option<g::DepthTarget>,
    pub depth_format: v::Format,
    pub stencil_format: v::Format,
    pub area: v::Rect2D,
    pub written: &'a [AttachedTexture],
}
impl Executor {
    pub(in crate::native::replay) fn graphics_discard(
        &mut self,
        runtime: &DeviceSession,
        color: Option<i32>,
    ) -> Result<(), Error> {
        let targets = self
            .active
            .graphics
            .snapshot
            .targets
            .as_ref()
            .ok_or_else(|| {
                Error::Unsupported("NVN attachment discard without render targets".into())
            })?;
        let attached = if let Some(index) = color {
            let index = usize::try_from(index)
                .ok()
                .filter(|&i| i < targets.count as usize)
                .ok_or(Error::Argument)?;
            targets.color[index]
        } else {
            targets.depth
        };
        // A missing attachment has no contents to relinquish.
        if let Some(attached) = attached {
            self.discard_attachment(runtime, super::super::textures::attachment_write(attached))?;
        }
        Ok(())
    }

    pub(super) fn graphics_targets<'a>(
        &mut self,
        runtime: &DeviceSession,
        state: &'a Snapshot,
    ) -> Result<Targets<'a>, Error> {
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
            written: &targets.writes,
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
        }
        out.area.extent = match extent {
            Some(extent) => extent,
            None => attachmentless_extent(state)?,
        };
        Ok(out)
    }

    pub(in crate::native::replay) fn graphics_clear_color(
        &mut self,
        runtime: &DeviceSession,
        clear: &ClearColor,
    ) -> Result<(), Error> {
        if clear.mask == 0 {
            return Ok(());
        }
        if !self.attachment_render_gate(runtime)? {
            return Ok(());
        }
        if clear.mask != 15 {
            return Err(Error::Unsupported(
                "NVN masked color attachment clear".into(),
            ));
        }
        let targets = self
            .active
            .graphics
            .snapshot
            .targets
            .as_ref()
            .ok_or_else(|| Error::Unsupported("NVN color clear without render targets".into()))?;
        let index = usize::try_from(clear.index)
            .ok()
            .filter(|&n| n < targets.count as usize)
            .ok_or(Error::Argument)?;
        let attached = targets.color[index]
            .ok_or_else(|| Error::Unsupported("NVN clear of missing color attachment".into()))?;
        runtime.pending_texture_write(attached.serial.value())?;
        let (resolved, mut overwrite) =
            self.clear_attachment(runtime, &attached, v::ImageAspectFlags::COLOR)?;
        if let Some(overwrite) = &mut overwrite {
            overwrite.validate(runtime)?;
        }
        self.gpu
            .clear_color(resolved.view, clear.rgba)
            .map_err(Error::Renderer)?;
        if let Some(overwrite) = overwrite {
            self.commit_clear_overwrite(runtime, overwrite)?;
        }
        self.texture_written(runtime, super::super::textures::attachment_write(attached))
    }

    pub(in crate::native::replay) fn graphics_clear_depth(
        &mut self,
        runtime: &DeviceSession,
        clear: &ClearDepthStencil,
    ) -> Result<(), Error> {
        let stencil_mask = clear.stencil_mask as u32 & 255;
        if clear.depth_mask == 0 && stencil_mask == 0 {
            return Ok(());
        }
        if !self.attachment_render_gate(runtime)? {
            return Ok(());
        }
        if stencil_mask != 0 && stencil_mask != 255 {
            return Err(Error::Unsupported(
                "NVN masked stencil attachment clear".into(),
            ));
        }
        let attached = self
            .active
            .graphics
            .snapshot
            .targets
            .as_ref()
            .and_then(|t| t.depth)
            .ok_or_else(|| {
                Error::Unsupported("NVN depth/stencil clear without attachment".into())
            })?;
        runtime.pending_texture_write(attached.serial.value())?;
        let aspects = (if clear.depth_mask != 0 {
            v::ImageAspectFlags::DEPTH
        } else {
            v::ImageAspectFlags::empty()
        }) | (if stencil_mask != 0 {
            v::ImageAspectFlags::STENCIL
        } else {
            v::ImageAspectFlags::empty()
        });
        let (resolved, mut overwrite) = self.clear_attachment(runtime, &attached, aspects)?;
        if let Some(overwrite) = &mut overwrite {
            overwrite.validate(runtime)?;
        }
        self.gpu
            .clear_depth_stencil(
                resolved.view,
                (clear.depth_mask != 0).then_some(clear.depth),
                (stencil_mask != 0).then_some(clear.stencil as u32),
            )
            .map_err(Error::Renderer)?;
        if let Some(overwrite) = overwrite {
            self.commit_clear_overwrite(runtime, overwrite)?;
        }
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

// With no attachments there is no image extent to clip rasterization. Cover
// the guest's actual viewport/scissor, including positive viewport offsets;
// the ordinary device transform and dynamic scissor still determine coverage.
// Storage and vertex side effects continue through the normal draw recorder.
fn attachmentless_extent(state: &Snapshot) -> Result<v::Extent2D, Error> {
    let mut end = [0.0f64; 2];
    if let Some(viewport) = state.viewport {
        if ![viewport.x, viewport.y, viewport.width, viewport.height]
            .iter()
            .all(|v| v.is_finite())
            || viewport.width <= 0.0
            || viewport.height == 0.0
        {
            return Err(Error::Argument);
        }
        end = [
            f64::from(viewport.x)
                .max(f64::from(viewport.x) + f64::from(viewport.width))
                .ceil(),
            f64::from(viewport.y)
                .max(f64::from(viewport.y) + f64::from(viewport.height))
                .ceil(),
        ];
    }
    if let Some(scissor) = state.scissor {
        if scissor.width < 0 || scissor.height < 0 {
            return Err(Error::Argument);
        }
        end[0] = end[0].max(f64::from(scissor.x) + f64::from(scissor.width));
        end[1] = end[1].max(f64::from(scissor.y) + f64::from(scissor.height));
    }
    if state.viewport.is_none() && state.scissor.is_none() {
        return Err(Error::Unsupported(
            "attachmentless draw requires viewport or scissor dimensions".into(),
        ));
    }
    if end.iter().any(|&v| v > f64::from(i32::MAX)) {
        return Err(Error::Unsupported(
            "attachmentless render area exceeds signed Vulkan coordinate range".into(),
        ));
    }
    // Vulkan requires a nonzero render area even for an empty/offscreen
    // scissor. This minimum does not synthesize fragments or skip vertex work.
    Ok(v::Extent2D {
        width: end[0].max(1.0) as u32,
        height: end[1].max(1.0) as u32,
    })
}
