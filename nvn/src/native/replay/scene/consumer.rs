//! Replace one proven scene reader, never a guest reconstruction operation.
use super::*;
use crate::native::replay::graphics::Snapshot;
use shader::native as n;
use std::collections::HashMap;
use vk::graphics as g;

impl Executor {
    pub(in crate::native::replay) fn resolve_scene_for_draw(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        fragment: Option<&n::Source>,
        extent: v::Extent2D,
        images: &mut [g::ImageBinding],
    ) -> Result<(), Error> {
        let Some(captured) = &self.scene.captured else {
            return Ok(());
        };
        let Some(fragment) = fragment else {
            return Ok(());
        };
        let output = self.scene.output.ok_or(Error::Argument)?;
        let command = self.command_cursor.ok_or(Error::Argument)?;
        let canvas = state
            .viewport
            .map_or([extent.width, extent.height] == output, |view| {
                view.x == 0.0
                    && view.y == 0.0
                    && view.width == output[0] as f32
                    && view.height == output[1] as f32
            });
        if self
            .scene
            .resolved
            .as_ref()
            .is_some_and(|r| r.consumed || r.command != command)
            || !canvas
            || extent.width < output[0]
            || extent.height < output[1]
            || state.scissor.is_some_and(|clip| {
                clip.x > 0
                    || clip.y > 0
                    || i64::from(clip.x) + i64::from(clip.width) < i64::from(output[0])
                    || i64::from(clip.y) + i64::from(clip.height) < i64::from(output[1])
            })
        {
            return Ok(());
        }
        let (image, color_cut, input) = (captured.image, captured.color_cut, captured.extent);
        let Some(targets) = &state.targets else {
            return Ok(());
        };
        // This must be a real scene-to-canvas reader, not framebuffer feedback
        // or another same-extent pass in the guest's HDR processing chain.
        for attached in targets
            .color
            .iter()
            .take(targets.count as usize)
            .chain(std::iter::once(&targets.depth))
            .flatten()
        {
            if self.scene_image(*attached)?.1 == image {
                return Ok(());
            }
        }
        let Some(views) = self.scene_reader_views(runtime, fragment, image)? else {
            return Ok(());
        };
        let owner = self.scene.captured.as_ref().ok_or(Error::Argument)?.owner;
        let texture = self.textures.get(&owner).ok_or(Error::Object(owner))?;
        if texture.id != image {
            return Err(Error::Argument);
        }
        let generation = self
            .gpu
            .texture_write_generation(color_cut)
            .map_err(Error::Renderer)?;
        if self
            .scene
            .resolved
            .as_ref()
            .is_some_and(|r| r.source_generation != generation)
        {
            return Err(Error::Unsupported(
                "immutable scene color cut changed while its consumer was suspended".into(),
            ));
        }
        if self.scene.resolved.is_none() {
            let output_ids = vk::SceneOutput {
                image: self.id()?,
                view: self.id()?,
            };
            let scene = self
                .gpu
                .resolve_scene(color_cut, self.scene.frame, output_ids)
                .map_err(Error::Renderer)?;
            self.record_scene_status(runtime, scene.status, scene.sealed)?;
            self.scene.resolved = Some(Resolved {
                output: output_ids,
                views: HashMap::new(),
                command,
                source_generation: generation,
                consumed: false,
            });
            eprintln!(
                "nvn: FSR scene resolved frame={} source={image} input={input:?} output={output:?} consumer={command:?}; original normalized shader, tone/composite and UI retained",
                self.scene.frame
            );
        }
        self.scene_output_views(views)?;
        let replacements = &self.scene.resolved.as_ref().ok_or(Error::Argument)?.views;
        let mut replaced = 0;
        for binding in images {
            if binding.binding / n::IMAGE_BINDING_STRIDE == n::Stage::Fragment.native_index() as u32
                && let Some(replacement) = binding.view.and_then(|view| replacements.get(&view))
            {
                if binding.storage_write != Some(false) {
                    return Err(
                        Error::Argument.context("scene replacement reached a writable image")
                    );
                }
                binding.view = Some(*replacement);
                replaced += 1;
            }
        }
        if replaced == 0 {
            return Err(Error::Unsupported(
                "qualified scene reader had no matching live native descriptor".into(),
            ));
        }
        Ok(())
    }

    fn scene_reader_views(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        image: u64,
    ) -> Result<Option<HashMap<u64, v::ComponentMapping>>, Error> {
        let analysis = source.analysis().map_err(admission::scene_shader_error)?;
        if analysis
            .images
            .iter()
            .any(|usage| usage.kind != n::ImageKind::Sampled)
        {
            self.scene
                .reject("scene-to-canvas reader has storage-image effects");
            return Ok(None);
        }
        let handles = self.known_native_image_handles(runtime, source, &analysis)?;
        if handles.iter().any(Option::is_none) {
            self.scene
                .reject("scene-to-canvas reader has an opaque or unavailable handle");
            return Ok(None);
        }
        let Some(pool) = self.images.texture_pool else {
            return Ok(None);
        };
        let mut views = HashMap::new();
        for (usage, handle) in analysis.images.iter().zip(handles) {
            let handle = handle.ok_or(Error::Argument)?;
            let Some(attached) = runtime.texture_descriptor(pool, handle & 0xfffff)? else {
                continue;
            };
            // Preparing original native resources has already admitted every
            // candidate. Resolve again only to recheck its live owner/view.
            let (view, format, _) = self.native_texture_view(runtime, attached, false, false)?;
            if self.scene_image(attached)?.1 != image {
                continue;
            }
            if usage.kind != n::ImageKind::Sampled
                || usage.comparison
                || format != v::Format::B10G11R11_UFLOAT_PACK32
                || !Self::scene_view_is_whole(runtime, attached)?
                || !source
                    .normalized_base_sample(usage)
                    .map_err(admission::scene_shader_error)?
            {
                self.scene.reject("scene reader queries/fetches/offsets or otherwise depends on source texel resolution");
                return Ok(None);
            }
            views.insert(view, self.scene_hdr_components(attached, view)?);
        }
        Ok((!views.is_empty()).then_some(views))
    }
}
