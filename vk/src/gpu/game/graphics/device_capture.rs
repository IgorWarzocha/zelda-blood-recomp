//! Bounded diagnostics on the original current-NVN pipeline creation call.
use super::{DeviceGraphicsOptions, DeviceShaderStage, RetainedDevice};
use crate::{Error, gpu::pipeline_capture::Capture};
use ash::vk::{self, Handle};
use std::fmt::Write;

/// Original recipe and artifact identities borrowed from the admitted pipeline.
/// Construction is restricted to its retained Vulkan device.
#[derive(Clone, Copy)]
pub struct DeviceGraphicsCapture<'a> {
    capture: &'a Capture,
    recipe: &'a [u8; 32],
    artifacts: &'a [(vk::ShaderStageFlags, [u8; 32])],
}

impl RetainedDevice {
    pub fn graphics_capture<'a>(
        &'a self,
        recipe: &'a [u8; 32],
        artifacts: &'a [(vk::ShaderStageFlags, [u8; 32])],
    ) -> Option<DeviceGraphicsCapture<'a>> {
        let capture = self.owner.logical.pipeline_capture.as_ref()?;
        (capture.selected_recipe(recipe) || capture.mapping_enabled()).then_some(
            DeviceGraphicsCapture {
                capture,
                recipe,
                artifacts,
            },
        )
    }
}

impl DeviceGraphicsCapture<'_> {
    pub(super) fn flags(self) -> vk::PipelineCreateFlags {
        self.capture.recipe_flags(self.recipe)
    }

    /// Called only after a successful real create, including a genuine cache hit.
    /// A cache-only miss cannot consume the capture or enter the cold compiler.
    pub(super) fn complete(
        self,
        device: &ash::Device,
        pipeline: vk::Pipeline,
        stages: &[DeviceShaderStage<'_>],
        options: &DeviceGraphicsOptions<'_>,
    ) {
        if !stages
            .iter()
            .map(|stage| stage.stage)
            .eq(self.artifacts.iter().map(|a| a.0))
        {
            eprintln!("vk.rgp_pipeline_map stage identity mismatch; installed executable retained");
            return;
        }
        self.capture
            .map_native(pipeline, options.trace_id, self.recipe, self.artifacts);
        if !self.capture.first_recipe(self.recipe) {
            return;
        }
        let key = hex(self.recipe);
        let label = format!("native-recipe-{key}");
        let started = std::time::Instant::now();
        eprintln!(
            "vk.native_pipeline_capture phase=begin recipe={key} trace_id={:?} pipeline={:x} cache_only={}",
            options.trace_id,
            pipeline.as_raw(),
            options.cache_only
        );
        match self.write(device, pipeline, stages, options, &label) {
            Ok(()) => eprintln!(
                "vk.native_pipeline_capture phase=complete recipe={key} trace_id={:?} elapsed_ms={}",
                options.trace_id,
                started.elapsed().as_millis()
            ),
            Err(error) => eprintln!(
                "vk.native_pipeline_capture phase=failed recipe={key} trace_id={:?} error={error:?}; original executable retained",
                options.trace_id
            ),
        }
    }

    fn write(
        self,
        device: &ash::Device,
        pipeline: vk::Pipeline,
        stages: &[DeviceShaderStage<'_>],
        options: &DeviceGraphicsOptions<'_>,
        label: &str,
    ) -> Result<(), Error> {
        if !stages
            .iter()
            .map(|stage| stage.stage)
            .eq(self.artifacts.iter().map(|a| a.0))
        {
            return Err(Error::Phase);
        }
        let mut manifest = format!(
            "recipe={}\ntrace_id={:?}\npipeline={:x}\ncache_only={}\nheap={}\ndynamic_vertex_input={}\nsamples={}\nsample_shading={}\npatch_control_points={}\nrate_op={:?}\n",
            hex(self.recipe),
            options.trace_id,
            pipeline.as_raw(),
            options.cache_only,
            options.heap.is_some(),
            options.dynamic_vertex_input,
            options.samples.as_raw(),
            options.sample_shading,
            options.patch_control_points,
            options.rate_op,
        );
        for (stage, (_, artifact)) in stages.iter().zip(self.artifacts) {
            let _ = writeln!(
                manifest,
                "stage={} artifact={} words={} subgroup32={} full_subgroups={} specialization={:?}",
                stage.stage.as_raw(),
                hex(artifact),
                stage.spirv.len(),
                stage.subgroup32,
                stage.full_subgroups,
                stage.specialization
            );
            self.capture.words(label, stage.stage, stage.spirv)?;
        }
        self.capture
            .write(&format!("{label}-inputs.txt"), manifest.as_bytes())?;
        self.capture.native(device, label, pipeline)
    }
}

fn hex(bytes: &[u8; 32]) -> String {
    let mut value = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(value, "{byte:02x}");
    }
    value
}
