//! Scene reconstruction follows guest resources and logical present sources.
mod admission;
mod color;
mod consumer;
mod graph;
mod views;
pub(in crate::native::replay) use graph::Launch;

use super::{Error, Executor, Runtime};
use crate::record::AttachedTexture;
use std::collections::HashSet;
use vk::graphics::api as v;

#[derive(Default)]
pub(super) struct State {
    output: Option<[u32; 2]>,
    frame: u64,
    captured: Option<Captured>,
    resolved: Option<Resolved>,
    rejected: HashSet<&'static str>,
    trace: graph::Trace,
}

struct Captured {
    owner: u64,
    image: u64,
    color_cut: u64,
    extent: [u32; 2],
    _leases: Vec<crate::texture_lifetime::Leases>,
}

struct Resolved {
    output: vk::SceneOutput,
    views: std::collections::HashMap<u64, u64>,
    command: super::image_consumer::CommandKey,
    source_generation: u64,
    consumed: bool,
}

impl State {
    pub(super) fn protects(&self, serial: u64) -> bool {
        self.captured.as_ref().is_some_and(|c| c.owner == serial)
    }

    pub(super) fn transfer(
        &mut self,
        owner: u64,
        target: u64,
        owners: &crate::texture_lifetime::Owners,
    ) {
        if let Some(captured) = self.captured.as_mut().filter(|c| c.owner == owner) {
            captured.owner = target;
            captured._leases.push(owners.lease([target]));
        }
    }

    fn reject(&mut self, reason: &'static str) {
        if self.rejected.insert(reason) {
            eprintln!(
                "nvn: FSR scene boundary not eligible: {reason}; original guest operation retained"
            );
        }
    }
}

impl Runtime {
    pub fn configure_scene(&mut self, settings: Option<vk::SceneSettings>) -> Result<(), Error> {
        let renderer = self.renderer.as_mut().ok_or_else(|| {
            Error::Unsupported("scene configuration requires the opened renderer".into())
        })?;
        if renderer.scene.frame != 0 || renderer.scene.captured.is_some() {
            return Err(Error::Unsupported(
                "scene configuration is startup-only".into(),
            ));
        }
        let output = settings.as_ref().map(|s| [s.output_width, s.output_height]);
        renderer
            .gpu
            .configure_scene(settings)
            .map_err(Error::Renderer)?;
        renderer.scene = State {
            output,
            ..Default::default()
        };
        Ok(())
    }
}

impl Executor {
    /// Advance exactly once when a queued present's source becomes immutable,
    /// regardless of WSI availability. Retained-source retries never call here.
    pub(in crate::native) fn scene_present_source(&mut self, queue: u64) -> Result<(), Error> {
        if self.scene.output.is_none() {
            return Ok(());
        }
        self.scene.trace.finish(
            self.scene.frame,
            queue,
            self.scene.resolved.as_ref().is_some_and(|r| r.consumed),
        );
        if self.scene.captured.is_some()
            && !self.scene.resolved.as_ref().is_some_and(|r| r.consumed)
        {
            return Err(Error::Unsupported(format!(
                "FSR frame {} on queue {queue:#x} captured HDR/depth/camera but found no proven normalized scene-to-canvas consumer; no downblit or guest reconstruction bypass is allowed",
                self.scene.frame,
            )));
        }
        if let Some(resolved) = self.scene.resolved.take() {
            // Ordinary view/image retirement follows the last actual guest
            // descriptor use, not merely the earlier FSR producer's receipt.
            for view in resolved.views.into_values() {
                if view != resolved.output.view {
                    self.gpu
                        .destroy_texture_view(view)
                        .map_err(Error::Renderer)?;
                }
            }
            self.gpu
                .destroy_texture_view(resolved.output.view)
                .map_err(Error::Renderer)?;
            self.gpu
                .destroy_texture(resolved.output.image)
                .map_err(Error::Renderer)?;
        }
        if let Some(captured) = self.scene.captured.take() {
            self.gpu
                .destroy_texture(captured.color_cut)
                .map_err(Error::Renderer)?;
            if !self.operation_textures.residency_pinned(captured.owner)
                && !self.image_consumers.visibility_pinned(captured.owner)
            {
                self.texture_cache.inactive.unpin(captured.owner);
            }
        }
        self.scene.frame = self.scene.frame.checked_add(1).ok_or(Error::Argument)?;
        Ok(())
    }

    pub(in crate::native::replay) fn scene_draw_complete(&mut self) {
        if let Some(resolved) = self.scene.resolved.as_mut() {
            if self.command_cursor == Some(resolved.command) {
                resolved.consumed = true;
            }
        }
    }

    fn scene_image(&self, attached: AttachedTexture) -> Result<(u64, u64), Error> {
        let owner = self.operation_textures.owner(attached.serial.value());
        let image = self.textures.get(&owner).ok_or(Error::Object(owner))?.id;
        Ok((owner, image))
    }

    fn scene_view_is_whole(runtime: &Runtime, attached: AttachedTexture) -> Result<bool, Error> {
        let texture = runtime
            .textures
            .get(&attached.serial.value())
            .ok_or(Error::Object(attached.serial.value()))?;
        Ok(texture.desc.target == 1
            && texture.desc.depth.max(1) == 1
            && texture.desc.levels.max(1) == 1
            && texture.desc.samples.max(1) == 1
            && attached.view.is_none_or(|view| {
                (!view.set_levels || view.base_level == 0 && view.levels <= 1)
                    && (!view.set_layers || view.min_layer == 0 && view.layers <= 1)
                    && (!view.set_format || u32::from(view.format) == texture.desc.format)
                    && (!view.set_target || u32::from(view.target) == texture.desc.target)
                    && (!view.set_depth_stencil_mode || view.depth_stencil_mode == 0)
            }))
    }
}
