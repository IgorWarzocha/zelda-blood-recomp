mod create;
mod features;
mod libraries;
mod validate;
use super::{super::GameRenderer, DescriptorBinding, GraphicsPipeline};
use crate::Error;
use ash::vk;
pub(super) use features::uses_draw_parameters;
use features::{requires_sample_shading, writes_sample_mask};

pub(super) struct Pipeline {
    pub handle: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub set_layout: vk::DescriptorSetLayout,
    pub bindings: Vec<DescriptorBinding>,
    pub colors: Vec<vk::Format>,
    pub depth: vk::Format,
    pub stencil: vk::Format,
    pub vertex_bindings: Vec<vk::VertexInputBindingDescription>,
    pub attributes: Vec<vk::VertexInputAttributeDescription>,
    pub restart: bool,
    pub mesh: bool,
    pub task: bool,
    pub writes_sample_mask: bool,
    pub shading_rate: super::ShadingRateState,
    pub guest_primitive_rates: [u32; 16],
    pub heap: Option<super::heap::Plan>,
    pub pre_raster: Option<std::sync::Arc<super::libraries::Library>>,
    pub fragment: Option<std::sync::Arc<super::libraries::Library>>,
    pub depth_state: super::DepthState,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub raster: super::RasterState,
    pub negative_one_to_one: bool,
    pub native: Option<super::super::native::NativePipelineOptions>,
    pub dynamic_native: bool,
    pub stages: vk::ShaderStageFlags,
    pub samples: vk::SampleCountFlags,
}
impl Pipeline {
    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.handle, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
pub(super) fn supported_descriptor(kind: vk::DescriptorType) -> bool {
    matches!(
        kind,
        vk::DescriptorType::UNIFORM_BUFFER
            | vk::DescriptorType::STORAGE_BUFFER
            | vk::DescriptorType::COMBINED_IMAGE_SAMPLER
            | vk::DescriptorType::SAMPLED_IMAGE
            | vk::DescriptorType::STORAGE_IMAGE
            | vk::DescriptorType::SAMPLER
            | vk::DescriptorType::UNIFORM_TEXEL_BUFFER
            | vk::DescriptorType::STORAGE_TEXEL_BUFFER
    )
}
impl GameRenderer {
    pub(in crate::gpu::game) fn install_graphics_native_inner(
        &mut self,
        id: u64,
        spec: &GraphicsPipeline<'_>,
        options: super::super::native::NativePipelineOptions,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let _permit = if options.cache_only {
            None
        } else {
            let words = spec
                .stages
                .iter()
                .fold(0usize, |sum, stage| sum.saturating_add(stage.spirv.len()));
            Some(
                platform::memory::CompilationPermit::try_acquire_driver(words).map_err(
                    |error| {
                        eprintln!("vk: live graphics admission failed id={id}: {error}");
                        Error::Memory
                    },
                )?,
            )
        };
        let pipeline = self.compiler().build_graphics_native(
            spec,
            &self.logical.pipeline_cache,
            Some(id),
            options,
        )?;
        self.graphics.pipelines.insert(id, pipeline);
        Ok(())
    }

    pub fn install_graphics(&mut self, id: u64, spec: &GraphicsPipeline<'_>) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let pipeline = self
            .compiler()
            .build_graphics(spec, &self.logical.pipeline_cache, Some(id))
            .map_err(|error| {
                eprintln!("vk.pipeline_failure install_id={id} error={error:?}");
                error
            })?;
        self.graphics.pipelines.insert(id, pipeline);
        Ok(())
    }

    pub(super) fn compiler(&self) -> GraphicsCompiler {
        GraphicsCompiler {
            loaded: self.loaded.clone(),
            logical: self.logical.clone(),
            physical: self.adapter.physical,
            lifetime: self.lifetime.clone(),
        }
    }

    pub(super) fn build_overlay_pipeline(
        &self,
        spec: &GraphicsPipeline<'_>,
    ) -> Result<Pipeline, Error> {
        let cache = self.logical.pipeline_cache.utility(&self.logical.device);
        self.compiler().build_graphics(spec, cache, None)
    }
    pub fn destroy_graphics(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let pipeline = self.graphics.pipelines.remove(&id).ok_or(Error::Missing)?;
        self.defer_release(move |device| pipeline.destroy(device));
        Ok(())
    }
}

/// Immutable device/compiler ownership, with no queue or renderer maps shared
/// across compiler threads. All installed objects remain owned by GameRenderer.
pub(super) struct GraphicsCompiler {
    loaded: std::sync::Arc<crate::gpu::instance::Loaded>,
    pub(super) logical: std::sync::Arc<crate::gpu::logical::Logical>,
    physical: vk::PhysicalDevice,
    lifetime: std::sync::Arc<super::super::submission::DeviceLifetime>,
}

impl GraphicsCompiler {
    fn is_faulted(&self) -> bool {
        self.lifetime
            .faulted
            .load(std::sync::atomic::Ordering::Acquire)
    }
    pub(super) fn build_graphics(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        id: Option<u64>,
    ) -> Result<Pipeline, Error> {
        self.build_graphics_options(spec, cache, id, None)
    }

    pub(super) fn build_graphics_native(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        id: Option<u64>,
        native: super::super::native::NativePipelineOptions,
    ) -> Result<Pipeline, Error> {
        if native.cache_only && !self.logical.pipeline_cache_control {
            return Err(Error::PipelineCompileRequired);
        }
        self.build_graphics_options(spec, cache, id, Some(native))
    }

    fn build_graphics_options(
        &self,
        spec: &GraphicsPipeline<'_>,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
        id: Option<u64>,
        native: Option<super::super::native::NativePipelineOptions>,
    ) -> Result<Pipeline, Error> {
        let capture = id.and_then(|id| {
            self.logical
                .pipeline_capture
                .as_ref()
                .filter(|c| c.selected(id))
                .map(|c| (id, c))
        });
        let stages_mask = spec
            .stages
            .iter()
            .fold(vk::ShaderStageFlags::empty(), |mask, s| mask | s.stage);
        let samples = super::super::native::sample_count(
            native.as_ref().map_or(1, |n| n.rasterization_samples),
        )?;
        let dynamic_native = native.is_some() && self.logical.native_graphics.is_some();
        let sample_shading = samples != vk::SampleCountFlags::TYPE_1
            && spec.stages.iter().any(|s| {
                s.stage == vk::ShaderStageFlags::FRAGMENT && requires_sample_shading(s.spirv)
            });
        if sample_shading && self.logical.core_features.sample_rate_shading == 0 {
            return Err(Error::Unsupported);
        }
        if let Some(options) = native.as_ref() {
            for stage in spec.stages {
                super::super::native::validate_entry(stage.spirv, stage.stage)?;
                super::super::native::validate_hardware(
                    stage.spirv,
                    stage.stage,
                    options,
                    self.logical.cooperative_matrix,
                )?;
            }
            if !self.logical.buffer_device_address
                || self.logical.limits.max_push_constants_size
                    < super::super::native::NATIVE_ROOT_BYTES
                || !self.logical.native_shader_stages.contains(stages_mask)
                || !stages_mask.contains(options.subgroup32)
                || !self
                    .logical
                    .native_subgroup32_stages
                    .contains(options.subgroup32)
            {
                eprintln!(
                    "vk.native_pipeline: unsupported native stage/root/wave32 contract stages={stages_mask:?} requested32={:?} native32={:?}",
                    options.subgroup32, self.logical.native_subgroup32_stages
                );
                return Err(Error::Unsupported);
            }
        }
        let (mesh, task, bindings) = self.validate_graphics(spec, native.as_ref())?;
        if !matches!(
            spec.shading_rate.combiner,
            vk::FragmentShadingRateCombinerOpKHR::KEEP
                | vk::FragmentShadingRateCombinerOpKHR::REPLACE
                | vk::FragmentShadingRateCombinerOpKHR::MIN
                | vk::FragmentShadingRateCombinerOpKHR::MAX
        ) {
            eprintln!("vk.pipeline_failure: unsupported palette shading-rate combiner");
            return Err(Error::Unsupported);
        }
        let native_rates = spec.stages.iter().any(|s| {
            let mut offset = 5;
            while let Some(&word) = s.spirv.get(offset) {
                let count = (word >> 16) as usize;
                if count == 0 || offset + count > s.spirv.len() {
                    break;
                }
                // Only the primitive output requires the primitive feature;
                // a fragment ShadingRateKHR input uses the same capability.
                let primitive = match word & 0xffff {
                    71 if count == 4 => s.spirv[offset + 2] == 11 && s.spirv[offset + 3] == 4432,
                    72 if count == 5 => s.spirv[offset + 3] == 11 && s.spirv[offset + 4] == 4432,
                    _ => false,
                };
                if primitive {
                    return true;
                }
                offset += count;
            }
            false
        });
        if native_rates
            && !self
                .logical
                .shading_rate
                .as_ref()
                .is_some_and(|c| c.primitive)
        {
            eprintln!("vk.pipeline_failure: shader requires native primitiveFragmentShadingRate");
            return Err(Error::Unsupported);
        }
        if native_rates && mesh && !self.logical.primitive_rate_mesh {
            eprintln!(
                "vk.pipeline_failure: mesh shader requires native primitiveFragmentShadingRateMeshShader"
            );
            return Err(Error::Unsupported);
        }
        if !matches!(
            spec.shading_rate.combiner,
            vk::FragmentShadingRateCombinerOpKHR::KEEP
                | vk::FragmentShadingRateCombinerOpKHR::REPLACE
        ) && !self
            .logical
            .shading_rate
            .as_ref()
            .is_some_and(|c| c.nontrivial_combiners)
        {
            eprintln!(
                "vk.pipeline_failure: palette factorization requires nontrivial shading-rate combiners"
            );
            return Err(Error::Unsupported);
        }
        let writes_sample_mask = spec
            .stages
            .iter()
            .any(|s| s.stage == vk::ShaderStageFlags::FRAGMENT && writes_sample_mask(s.spirv));
        let mut shading_rate = spec.shading_rate;
        if let Some(caps) = &self.logical.shading_rate {
            for encoded in &mut shading_rate.primitive_rates {
                *encoded = caps.refine_for(
                    *encoded,
                    writes_sample_mask && !caps.shader_sample_mask,
                    samples,
                )?;
            }
        }
        let heap_stages = if (spec.native_shader_parts || native.is_some())
            && (native.is_none()
                || !bindings.is_empty()
                || self
                    .logical
                    .native_graphics
                    .as_ref()
                    .is_some_and(|n| n.diagnostic_native_gpl))
            && self.logical.native_graphics.as_ref().is_some_and(|device| {
                !device.diagnostic_sets
                    && (native.is_none()
                        || device.heap.properties.max_push_data
                            >= super::super::native::NATIVE_HEAP_END)
            }) {
            Some(if native.is_some() {
                spec.stages
                    .iter()
                    .map(|s| {
                        super::heap::native_stage(
                            s.stage,
                            s.spirv,
                            bindings
                                .iter()
                                .filter(|b| b.stages.intersects(s.stage))
                                .map(|b| (b.binding, b.kind)),
                        )
                    })
                    .collect::<Result<Vec<_>, Error>>()?
            } else {
                super::heap::stages(spec)?
            })
        } else {
            None
        };
        let heap_plan = heap_stages
            .as_ref()
            .map(|stages| super::heap::Plan::new(stages))
            .transpose()?;
        let (pre_raster, fragment) = self.linked_shader_libraries(
            spec,
            heap_stages.as_deref(),
            native.as_ref(),
            samples,
            sample_shading,
            shading_rate.primitive_rates,
            cache,
            capture.map(|(id, _)| id),
        )?;
        let device = &self.logical.device;
        let vk_bindings: Vec<_> = bindings
            .iter()
            .map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b.binding)
                    .descriptor_type(b.kind)
                    .descriptor_count(b.count)
                    .stage_flags(b.stages)
            })
            .collect();
        let set_layout = if heap_stages.is_some() || (native.is_some() && bindings.is_empty()) {
            vk::DescriptorSetLayout::null()
        } else {
            unsafe {
                device.create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&vk_bindings),
                    None,
                )
            }
            .map_err(|error| {
                validate::pipeline_failure(spec, "create_descriptor_set_layout", &[]);
                eprintln!("vk.pipeline_failure result={error:?}");
                Error::PipelineCreate {
                    result: error.as_raw(),
                }
            })?
        };
        let push_ranges: Vec<_> = native
            .as_ref()
            .map(|_| {
                vk::PushConstantRange::default()
                    .stage_flags(stages_mask)
                    .offset(0)
                    .size(super::super::native::NATIVE_ROOT_BYTES)
            })
            .into_iter()
            .collect();
        let layouts: Vec<_> = (set_layout != vk::DescriptorSetLayout::null())
            .then_some(set_layout)
            .into_iter()
            .collect();
        let layout = if heap_stages.is_some() {
            vk::PipelineLayout::null()
        } else {
            match unsafe {
                device.create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&layouts)
                        .push_constant_ranges(&push_ranges),
                    None,
                )
            } {
                Ok(layout) => layout,
                Err(error) => {
                    validate::pipeline_failure(spec, "create_pipeline_layout", &[]);
                    eprintln!("vk.pipeline_failure result={error:?}");
                    unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                    return Err(Error::PipelineCreate {
                        result: error.as_raw(),
                    });
                }
            }
        };
        let result = self.create_handle(
            spec,
            cache,
            heap_stages.as_deref(),
            pre_raster.as_ref(),
            fragment.as_ref(),
            layout,
            native.as_ref(),
            samples,
            sample_shading,
            shading_rate,
            capture,
            mesh,
            dynamic_native,
        );
        let handle = match result {
            Ok(handle) => handle,
            Err(error) => {
                unsafe {
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(error);
            }
        };
        if let Some((id, capture)) = capture {
            if let Err(error) = capture.native(device, &format!("pipeline-{id}"), handle) {
                unsafe {
                    device.destroy_pipeline(handle, None);
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                return Err(error);
            }
        }
        Ok(Pipeline {
            handle,
            layout,
            set_layout,
            bindings,
            colors: spec.colors.iter().map(|c| c.format).collect(),
            depth: spec.depth_format,
            stencil: spec.stencil_format,
            vertex_bindings: spec.vertex_bindings.to_vec(),
            attributes: spec.vertex_attributes.to_vec(),
            restart: spec.primitive_restart,
            mesh,
            task,
            shading_rate,
            guest_primitive_rates: spec.shading_rate.primitive_rates,
            heap: heap_plan,
            pre_raster,
            fragment,
            depth_state: spec.depth,
            sample_mask: spec.sample_mask,
            alpha_to_coverage: spec.alpha_to_coverage,
            raster: spec.raster,
            negative_one_to_one: spec.negative_one_to_one,
            writes_sample_mask,
            native,
            dynamic_native,
            stages: stages_mask,
            samples,
        })
    }
}
