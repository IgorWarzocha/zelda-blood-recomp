//! Original HDR identity and GPU-visible camera/depth form the scene cut.
use super::*;
use crate::native::replay::{Range, graphics::Snapshot};
use shader::native as n;

const SCENE_ORIGIN: u64 = 0x2407_c9a1_4d62_a1d6;
const CAMERA_BYTES: u64 = 21 * 16;

impl Executor {
    pub(in crate::native::replay) fn scene_allows_draw_stream(
        &self,
        fragment: Option<&n::Source>,
    ) -> bool {
        fragment.is_none_or(|fragment| {
            (self.scene.captured.is_some()
                || fragment
                    .original_identity()
                    .is_ok_and(|source| source != SCENE_ORIGIN))
                && self
                    .scene_stage(fragment)
                    .is_ok_and(|stage| stage.is_none())
        })
    }

    pub(in crate::native::replay) fn capture_scene_before_draw(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        fragment: Option<&n::Source>,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        if !self.gpu.scene_enabled() || self.scene.captured.is_some() {
            return Ok(());
        }
        let Some(fragment) = fragment else {
            return Ok(());
        };
        if fragment.original_identity().map_err(scene_shader_error)? != SCENE_ORIGIN {
            return Ok(());
        }
        if !self.depth_minus_w {
            self.scene.reject("guest clip depth is not minus-W to W");
            return Ok(());
        }
        let Some(targets) = &state.targets else {
            return Ok(());
        };
        let (Some(color), Some(depth)) = (targets.color[0], targets.depth) else {
            self.scene
                .reject("HDR color zero and depth attachment are both required");
            return Ok(());
        };
        let Some(pool) = self.images.texture_pool else {
            return Ok(());
        };
        let handle = self.images.textures[n::Stage::Fragment.nvn_index()][10];
        let Some(sampled) = runtime.texture_descriptor(pool, (handle & 0xfffff) as u32)? else {
            return Ok(());
        };
        if !Self::scene_view_is_whole(runtime, sampled)?
            || !Self::scene_view_is_whole(runtime, color)?
            || !Self::scene_view_is_whole(runtime, depth)?
        {
            self.scene
                .reject("scene requires whole single-sample 2D color/depth views");
            return Ok(());
        }
        let (sampled_view, format, extent) =
            self.native_texture_view(runtime, sampled, false, false)?;
        let (_, depth_format, depth_extent) =
            self.native_texture_view(runtime, depth, false, false)?;
        if format != v::Format::B10G11R11_UFLOAT_PACK32
            || depth_format != v::Format::D32_SFLOAT
            || extent != depth_extent
        {
            self.scene
                .reject("scene HDR/depth formats or extents do not match");
            return Ok(());
        }
        let components = self.scene_hdr_components(sampled, sampled_view)?;
        if components.r != v::ComponentSwizzle::R
            || components.g != v::ComponentSwizzle::G
            || components.b != v::ComponentSwizzle::B
        {
            self.scene
                .reject("scene HDR sampled RGB does not match its raw render channels");
            return Ok(());
        }
        let (owner, image) = self.scene_image(sampled)?;
        if image != self.scene_image(color)?.1 {
            self.scene
                .reject("fragment slot ten is not the actual color-zero image");
            return Ok(());
        }
        let size = [extent.width, extent.height];
        if !self
            .scene
            .output
            .is_some_and(|output| size[0] < output[0] && size[1] < output[1])
        {
            return Err(Error::Unsupported(
                "FSR preset did not produce a lower-resolution HDR scene than its output canvas"
                    .into(),
            ));
        }
        let camera = self.ubos[n::Stage::Fragment.nvn_index()][0];
        if camera.address == 0 || camera.size < CAMERA_BYTES {
            return Err(Error::Unsupported(
                "scene camera UBO0 lacks its original 336 bytes".into(),
            ));
        }
        let binding = self.range_with_queued_inputs(
            runtime,
            Range {
                address: camera.address,
                size: CAMERA_BYTES,
            },
            transients,
        )?;
        if binding.2 != CAMERA_BYTES {
            return Err(Error::Argument);
        }
        let depth_image = self.scene_image(depth)?.1;
        self.gpu
            .capture_scene(
                depth_image,
                self.scene.frame,
                vk::SceneCamera {
                    buffer: binding.0,
                    offset: binding.1,
                },
            )
            .map_err(Error::Renderer)?;
        self.scene.captured = Some(Captured {
            owner,
            image,
            color_cut: None,
            extent: size,
            _leases: vec![
                runtime
                    .texture_owners
                    .lease([sampled.serial.value(), owner]),
            ],
        });
        self.texture_cache.inactive.pin(owner);
        self.scene.trace.begin(self.scene.frame, image);
        eprintln!(
            "nvn: FSR HDR scene captured frame={} queue={:?} image={image} extent={size:?}; immutable GPU depth/camera, HDR colour cut follows its original in-place effects",
            self.scene.frame,
            self.command_cursor.map(|key| key.0)
        );
        Ok(())
    }
}

pub(super) fn scene_shader_error(error: n::Error) -> Error {
    Error::Unsupported(format!("scene source contract: {error:?}"))
}
