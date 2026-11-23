//! Device-local ASTC decoder ABI shared by both Vulkan recorders.
use ash::vk;

type Created = Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>;

/// The compute pipeline and set layout for the immutable ASTC LDR shader.
pub struct AstcPipeline {
    device: ash::Device,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    descriptors: vk::DescriptorSetLayout,
}

impl AstcPipeline {
    pub(super) fn create(
        device: &ash::Device,
        capture: Option<super::super::DeviceComputeCapture<'_>>,
        create_compute: impl FnOnce(vk::ComputePipelineCreateInfo<'_>) -> Created,
    ) -> Result<Self, vk::Result> {
        // Keep partial ownership local so each failed create destroys only
        // handles already made. The shader module is needed only by creation.
        let mut p = Self {
            device: device.clone(),
            pipeline: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
            descriptors: vk::DescriptorSetLayout::null(),
        };
        let bindings = std::array::from_fn::<_, 3, _>(|i| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(i as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        p.descriptors = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?
        };
        let sets = [p.descriptors];
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(36)];
        p.layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&sets)
                    .push_constant_ranges(&push),
                None,
            )?
        };
        let words: Vec<_> = include_bytes!("decode.comp.spv")
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let mut module = crate::gpu::shader_module::ShaderModule::new(device, &words, false)?;
        let info = vk::ComputePipelineCreateInfo::default()
            .flags(capture.map_or(vk::PipelineCreateFlags::empty(), |c| c.flags()))
            .layout(p.layout)
            .stage(module.stage(vk::ShaderStageFlags::COMPUTE));
        p.pipeline = match create_compute(info) {
            Ok(pipelines) => pipelines[0],
            Err((pipelines, error)) => {
                for pipeline in pipelines {
                    unsafe { device.destroy_pipeline(pipeline, None) };
                }
                return Err(error);
            }
        };
        if let Some(capture) = capture {
            capture.complete(
                p.pipeline,
                &super::super::DeviceShaderStage {
                    stage: vk::ShaderStageFlags::COMPUTE,
                    spirv: &words,
                    specialization: &[],
                    subgroup32: false,
                    full_subgroups: false,
                },
            );
        }
        Ok(p)
    }

    /// Bind tight compressed blocks, writable decoded scratch and lookup tables.
    ///
    /// # Safety
    /// All buffers and descriptor windows must be valid on this device and
    /// remain valid through the last GPU use of the returned binding.
    pub unsafe fn binding(
        &self,
        buffers: &[vk::DescriptorBufferInfo; 3],
    ) -> Result<AstcBinding, vk::Result> {
        let device = &self.device;
        let pool = unsafe {
            device.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&[vk::DescriptorPoolSize::default()
                        .ty(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(3)]),
                None,
            )?
        };
        let mut binding = AstcBinding {
            device: device.clone(),
            pool,
            set: vk::DescriptorSet::null(),
        };
        binding.set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[self.descriptors]),
            )?
        }[0];
        let writes = std::array::from_fn::<_, 3, _>(|i| {
            vk::WriteDescriptorSet::default()
                .dst_set(binding.set)
                .dst_binding(i as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(std::slice::from_ref(&buffers[i]))
        });
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok(binding)
    }

    /// Begin recording ASTC work onto the caller's compute-capable command buffer.
    ///
    /// # Safety
    /// The command must be recording outside rendering on this device, and the
    /// binding must match this pipeline's descriptor ABI.
    pub unsafe fn bind(&self, cmd: vk::CommandBuffer, binding: &AstcBinding) {
        unsafe {
            self.device
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.device.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[binding.set],
                &[],
            );
        }
    }

    /// Decode one tightly packed rectangular strip, to scratch starting at zero.
    ///
    /// # Safety
    /// The caller must bind the pipeline, provide valid block/mip dimensions and
    /// storage windows, and synchronize the input and scratch accesses.
    pub unsafe fn dispatch(
        &self,
        cmd: vk::CommandBuffer,
        input_block: u32,
        [width, height]: [u32; 2],
        [bw, bh]: [u32; 2],
        srgb: bool,
    ) {
        let bx = width.div_ceil(bw);
        let by = height.div_ceil(bh);
        let bpw = (64 / (bw * bh)).max(1);
        let params = [
            input_block,
            0,
            width,
            height,
            bw,
            bh,
            bx,
            bx * by,
            u32::from(srgb),
        ];
        let push: [u8; 36] = std::array::from_fn(|i| params[i / 4].to_ne_bytes()[i % 4]);
        unsafe {
            self.device.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &push,
            );
            self.device.cmd_dispatch(cmd, bx.div_ceil(bpw), by, 1);
        }
    }
}

impl Drop for AstcPipeline {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptors, None);
        }
    }
}

/// Immutable decoder descriptor set. The caller retains its backing buffers.
pub struct AstcBinding {
    device: ash::Device,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
}

impl Drop for AstcBinding {
    fn drop(&mut self) {
        unsafe { self.device.destroy_descriptor_pool(self.pool, None) }
    }
}
