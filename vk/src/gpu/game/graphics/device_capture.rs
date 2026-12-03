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
    pub fn execution_labels(&self) -> Option<&ash::ext::debug_utils::Device> {
        self.owner.logical.execution_labels.as_ref()
    }

    pub fn pipeline_statistics_query(&self) -> bool {
        self.owner.logical.core_features.pipeline_statistics_query != 0
    }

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

/// Mapping-only metadata borrowed from the original compute pipeline owner.
/// The artifact is the prepared native fingerprint, never a digest of utility words.
#[derive(Clone, Copy)]
pub struct DeviceComputeCapture<'a> {
    capture: &'a Capture,
    artifact: Option<&'a [u8; 32]>,
    source: &'static str,
}

impl RetainedDevice {
    pub fn compute_capture<'a>(
        &'a self,
        artifact: Option<&'a [u8; 32]>,
        source: &'static str,
    ) -> Option<DeviceComputeCapture<'a>> {
        DeviceComputeCapture::new(
            self.owner.logical.pipeline_capture.as_ref(),
            artifact,
            source,
        )
    }

    /// Create a utility compute pipeline with source-owned optional diagnostics.
    ///
    /// # Safety
    /// The layout and shader must satisfy create_device_compute's requirements
    /// on this device. The caller owns the pipeline and every consuming use.
    pub unsafe fn create_compute_pipeline(
        &self,
        layout: vk::PipelineLayout,
        shader: &DeviceShaderStage<'_>,
        source: &'static str,
    ) -> Result<vk::Pipeline, vk::Result> {
        unsafe {
            super::device_pipeline::create_device_compute(
                self.device(),
                layout,
                shader,
                None,
                None,
                false,
                self.compute_capture(None, source),
            )
        }
    }

    /// Retain driver data for a fixed backend utility needed on device open.
    /// This does not read or publish guest shader artifacts.
    ///
    /// # Safety
    /// Same layout, shader and lifetime requirements as `create_compute_pipeline`.
    pub unsafe fn create_cached_compute_utility(
        &self,
        layout: vk::PipelineLayout,
        shader: &DeviceShaderStage<'_>,
        source: &'static str,
    ) -> Result<vk::Pipeline, vk::Result> {
        let device = self.device();
        unsafe {
            super::device_pipeline::create_device_compute(
                device,
                layout,
                shader,
                None,
                Some(self.pipeline_cache().utility(device)),
                false,
                self.compute_capture(None, source),
            )
        }
    }
}

impl<'a> DeviceComputeCapture<'a> {
    pub(in crate::gpu) fn new(
        capture: Option<&'a Capture>,
        artifact: Option<&'a [u8; 32]>,
        source: &'static str,
    ) -> Option<Self> {
        let capture = capture.filter(|capture| capture.mapping_enabled())?;
        Some(Self {
            capture,
            artifact,
            source,
        })
    }

    pub(in crate::gpu) fn with_source(self, source: &'static str) -> Self {
        Self { source, ..self }
    }

    pub(in crate::gpu) fn flags(self) -> vk::PipelineCreateFlags {
        vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR
    }

    pub(in crate::gpu) fn complete(self, pipeline: vk::Pipeline, shader: &DeviceShaderStage<'_>) {
        self.capture
            .map_compute(pipeline, self.source, self.artifact, shader);
    }
}
