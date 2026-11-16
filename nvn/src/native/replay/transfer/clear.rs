//! Command clears share exact overwrite ownership with attachment clears.
use super::super::textures::{ClearPreparation, observe_command_clear};
use super::*;
use vk::graphics::api as v;
mod dependency;

impl Executor {
    pub(super) fn clear_texture_region(
        &mut self,
        runtime: &Runtime,
        clear: &ClearTexture,
    ) -> Result<(), Error> {
        let texture = runtime
            .textures
            .get(&clear.texture.value())
            .ok_or(Error::Object(clear.texture.value()))?;
        crate::native::texture_layout::layout(&texture.desc)
            .map_err(|e| Error::Unsupported(format!("texture transfer layout: {e:?}")))?;
        if clear.mask == 0 {
            return Ok(());
        }
        if clear.mask & 15 != 15 {
            return Err(Error::Unsupported("masked texture clear".into()));
        }
        runtime
            .pending_texture_write(clear.texture.value())
            .map_err(|error| {
                self.clear_dependency_error("pending-texture-write", clear.texture.value(), error)
            })?;
        // Validate all coordinates against native subresource geometry first.
        runtime.validate_texture_region(clear.texture.value(), clear.view, clear.region)?;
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
        let info = crate::native::texture_layout::format_info(desc.format)
            .map_err(|e| Error::Unsupported(format!("clear format: {e:?}")))?;
        let aspects = if info.depth || info.stencil {
            (if info.depth {
                v::ImageAspectFlags::DEPTH
            } else {
                v::ImageAspectFlags::empty()
            }) | (if info.stencil {
                v::ImageAspectFlags::STENCIL
            } else {
                v::ImageAspectFlags::empty()
            })
        } else {
            v::ImageAspectFlags::COLOR
        };
        let (mut overwrite, fallback) =
            match self.prepare_clear_overwrite(runtime, attached, aspects)? {
                ClearPreparation::Ready(plan) => (Some(plan), None),
                ClearPreparation::Fallback(reason) => {
                    self.materialize_transfer_texture(runtime, clear.texture.value())
                        .map_err(|error| {
                            self.clear_dependency_error(
                                "fallback-materialize",
                                clear.texture.value(),
                                error,
                            )
                        })?;
                    (None, Some(reason))
                }
            };
        let view = if overwrite.is_some() {
            self.clear_texture_view(runtime, attached)
        } else {
            self.resolve_texture_view(runtime, attached, false, true)
        };
        let (id, _, _) = view.map_err(|error| {
            self.clear_dependency_error("clear-view", clear.texture.value(), error)
        })?;
        if let Some(plan) = &mut overwrite {
            plan.validate(runtime)?;
        }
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
        let (dirty_texels, prior_aliases) = overwrite
            .as_ref()
            .map_or((0, 0), |plan| plan.command_impact());
        if let Some(plan) = overwrite {
            self.commit_clear_overwrite(runtime, plan)?;
        }
        self.texture_written(runtime, attached)?;
        observe_command_clear(clear.texture.value(), fallback, dirty_texels, prior_aliases);
        Ok(())
    }
}
