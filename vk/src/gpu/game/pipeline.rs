use super::graphics::DescriptorBinding;
use crate::Error;
use crate::gpu::logical::Logical;
use ash::vk;

pub(super) struct Program {
    pub(super) pipeline: vk::Pipeline,
    pub(super) layout: vk::PipelineLayout,
    pub(super) set_layout: vk::DescriptorSetLayout,
    pub(super) bindings: Vec<DescriptorBinding>,
    pub(super) native: Option<super::native::NativePipelineOptions>,
    pub(super) heap: Option<super::graphics::heap::Plan>,
}

impl Program {
    pub(super) fn create(
        logical: &Logical,
        cache: &super::super::pipeline_cache::PipelineCache,
        words: &[u32],
        bindings: &[DescriptorBinding],
        pin_subgroup32: bool,
        cooperative_matrix: bool,
    ) -> Result<Self, Error> {
        Self::create_options(
            logical,
            cache,
            words,
            bindings,
            pin_subgroup32
                && super::subgroup_pin::accepts_required_size(
                    vk::ShaderStageFlags::COMPUTE,
                    words,
                    logical.max_compute_subgroups,
                ),
            cooperative_matrix,
            None,
            None,
            None,
        )
    }

    pub(super) fn create_native(
        logical: &Logical,
        cache: &super::super::pipeline_cache::PipelineCache,
        words: &[u32],
        bindings: &[DescriptorBinding],
        options: super::native::NativePipelineOptions,
        entry: Result<(), Error>,
        local_size: Option<[u32; 3]>,
        heap: Option<&super::graphics::heap::Stage>,
        properties: Option<&super::super::descriptor_heap::Properties>,
    ) -> Result<Self, Error> {
        entry?;
        Self::create_options(
            logical,
            cache,
            words,
            bindings,
            options.subgroup32.contains(vk::ShaderStageFlags::COMPUTE)
                && super::subgroup_pin::accepts_local_size(
                    vk::ShaderStageFlags::COMPUTE,
                    local_size,
                    logical.max_compute_subgroups,
                ),
            false,
            Some(options),
            heap,
            properties,
        )
    }

    fn create_options(
        logical: &Logical,
        cache: &super::super::pipeline_cache::PipelineCache,
        words: &[u32],
        bindings: &[DescriptorBinding],
        pin_subgroup32: bool,
        cooperative_matrix: bool,
        native: Option<super::native::NativePipelineOptions>,
        heap: Option<&super::graphics::heap::Stage>,
        properties: Option<&super::super::descriptor_heap::Properties>,
    ) -> Result<Self, Error> {
        let device = &logical.device;
        if words.first() != Some(&0x07230203) {
            return Err(Error::Shader);
        }
        let specialization = super::native::StageSpecialization::new(
            vk::ShaderStageFlags::COMPUTE,
            native
                .as_ref()
                .map_or(&[][..], |options| &options.specialization),
            std::iter::empty(),
        )?;
        let specialization_info = specialization.info();
        let heap_plan = heap
            .map(|stage| super::graphics::heap::Plan::new(std::slice::from_ref(stage)))
            .transpose()?;
        let mappings = match (heap, properties) {
            (Some(stage), Some(properties)) => stage.mappings(properties)?,
            (None, None) => Vec::new(),
            _ => return Err(Error::Phase),
        };
        let mut sorted = bindings.to_vec();
        sorted.sort_by_key(|binding| binding.binding);
        if sorted.iter().any(|binding| binding.count == 0)
            || sorted
                .windows(2)
                .any(|pair| pair[0].binding == pair[1].binding)
        {
            return Err(Error::Pipeline);
        }
        let bindings_vk: Vec<_> = sorted
            .iter()
            .map(|binding| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding.binding)
                    .descriptor_type(binding.kind)
                    .descriptor_count(binding.count)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings_vk);
        let set_layout = if heap.is_some() || (native.is_some() && sorted.is_empty()) {
            vk::DescriptorSetLayout::null()
        } else {
            unsafe { device.create_descriptor_set_layout(&info, None) }.map_err(|error| {
                Error::PipelineCreate {
                    result: error.as_raw(),
                }
            })?
        };
        let push_ranges: Vec<_> = native
            .as_ref()
            .map(|_| {
                vk::PushConstantRange::default()
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
                    .offset(0)
                    .size(super::native::NATIVE_ROOT_BYTES)
            })
            .into_iter()
            .collect();
        let layouts: Vec<_> = (set_layout != vk::DescriptorSetLayout::null())
            .then_some(set_layout)
            .into_iter()
            .collect();
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&push_ranges);
        let layout = if heap.is_some() {
            vk::PipelineLayout::null()
        } else {
            match unsafe { device.create_pipeline_layout(&layout_info, None) } {
                Ok(layout) => layout,
                Err(error) => {
                    unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
                    return Err(Error::PipelineCreate {
                        result: error.as_raw(),
                    });
                }
            }
        };
        let words = heap.map_or(words, |stage| stage.words.as_ref());
        let mut module =
            match crate::gpu::shader_module::ShaderModule::new(device, words, logical.maintenance5)
            {
                Ok(module) => module,
                Err(error) => {
                    unsafe {
                        device.destroy_pipeline_layout(layout, None);
                        device.destroy_descriptor_set_layout(set_layout, None);
                    }
                    return Err(Error::PipelineCreate {
                        result: error.as_raw(),
                    });
                }
            };
        let mut subgroup = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default()
            .required_subgroup_size(32);
        let mut stage = module
            .stage(vk::ShaderStageFlags::COMPUTE)
            .specialization_info(&specialization_info);
        if pin_subgroup32 {
            stage = stage.push_next(&mut subgroup);
        }
        if cooperative_matrix {
            stage = stage.flags(vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS);
        }
        let mut mapping_info = super::super::descriptor_heap::MappingInfo::new(&mappings);
        if heap.is_some() {
            stage = stage.push_next(&mut mapping_info);
        }
        let capture = super::graphics::DeviceComputeCapture::new(
            logical.pipeline_capture.as_ref(),
            None,
            if native.is_some() {
                "vk.native_compute"
            } else {
                "vk.program_compute"
            },
        );
        let mut info = vk::ComputePipelineCreateInfo::default()
            .stage(stage)
            .layout(layout);
        if let Some(capture) = capture {
            info.flags |= capture.flags();
        }
        if native.as_ref().is_some_and(|options| options.cache_only) {
            info.flags |= vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;
        }
        let mut heap_flags = vk::PipelineCreateFlags2CreateInfoKHR::default().flags(
            vk::PipelineCreateFlags2KHR::from_raw(
                super::super::descriptor_heap::PIPELINE_FLAG | u64::from(info.flags.as_raw()),
            ),
        );
        let heap_flag_bits = heap_flags.flags;
        if heap.is_some() {
            info = info.push_next(&mut heap_flags);
        }
        let mut result = cache.create_compute(device, &[info]);
        if heap.is_some()
            && let Err((_, error)) = &result
            && crate::gpu::pipeline_cache::retry::allow(*error, info.flags, heap_flag_bits)
        {
            let error = *error;
            let failed = std::mem::replace(&mut result, Ok(Vec::new()));
            if let Err((pipelines, _)) = failed {
                crate::gpu::pipeline_cache::retry::destroy(device, &pipelines);
            }
            crate::gpu::pipeline_cache::retry::mark_unoptimized(&mut info.flags, info.p_next);
            result = cache.create_compute(device, &[info]);
            crate::gpu::pipeline_cache::retry::note(
                "compute",
                error,
                match &result {
                    Ok(_) => vk::Result::SUCCESS,
                    Err((_, result)) => *result,
                },
            );
        }
        match result {
            Ok(pipelines) => {
                if let Some(capture) = capture {
                    let constants = native
                        .as_ref()
                        .and_then(|options| {
                            options
                                .specialization
                                .iter()
                                .find(|stage| stage.stage == vk::ShaderStageFlags::COMPUTE)
                        })
                        .map_or(&[][..], |stage| stage.constants.as_ref());
                    capture.complete(
                        pipelines[0],
                        &super::graphics::DeviceShaderStage {
                            stage: vk::ShaderStageFlags::COMPUTE,
                            spirv: words,
                            specialization: constants,
                            subgroup32: pin_subgroup32,
                            full_subgroups: cooperative_matrix,
                        },
                    );
                }
                Ok(Self {
                    pipeline: pipelines[0],
                    layout,
                    set_layout,
                    bindings: sorted,
                    native,
                    heap: heap_plan,
                })
            }
            Err((pipelines, error)) => {
                unsafe {
                    for pipeline in pipelines {
                        device.destroy_pipeline(pipeline, None);
                    }
                    device.destroy_pipeline_layout(layout, None);
                    device.destroy_descriptor_set_layout(set_layout, None);
                }
                Err(if error == vk::Result::PIPELINE_COMPILE_REQUIRED {
                    Error::PipelineCompileRequired
                } else {
                    Error::PipelineCreate {
                        result: error.as_raw(),
                    }
                })
            }
        }
    }

    pub(super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
