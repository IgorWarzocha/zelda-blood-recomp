//! Direct compute uses the same queue, resource ledger and physical retirement.
use super::*;
use crate::gpu::game::pipeline::Program;

pub(super) fn create_program(
    logical: &crate::gpu::logical::Logical,
    cache: &crate::gpu::pipeline_cache::PipelineCache,
    words: &[u32],
    bindings: &[graphics::DescriptorBinding],
    options: NativePipelineOptions,
) -> Result<Program, Error> {
    if options.cache_only && !logical.pipeline_cache_control {
        return Err(Error::PipelineCompileRequired);
    }
    validate_hardware(
        words,
        vk::ShaderStageFlags::COMPUTE,
        &options,
        logical.cooperative_matrix,
    )?;
    if !logical.buffer_device_address
        || logical.limits.max_push_constants_size < NATIVE_ROOT_BYTES
        || options.patch_control_points != 0
        || options.rasterization_samples > 1
        || !vk::ShaderStageFlags::COMPUTE.contains(options.subgroup32)
        || !logical
            .native_subgroup32_stages
            .contains(options.subgroup32)
    {
        return Err(Error::Unsupported);
    }
    if bindings
        .iter()
        .any(|b| b.stages != vk::ShaderStageFlags::COMPUTE)
    {
        return Err(Error::Pipeline);
    }
    let native = logical
        .native_graphics
        .as_ref()
        .filter(|n| !bindings.is_empty() && n.heap.properties.max_push_data >= NATIVE_HEAP_END);
    let stage = native
        .map(|_| {
            graphics::heap::native_stage(
                vk::ShaderStageFlags::COMPUTE,
                words,
                bindings.iter().map(|b| (b.binding, b.kind)),
            )
        })
        .transpose()?;
    if let Some(native) = native {
        static HEAP: std::sync::Once = std::sync::Once::new();
        HEAP.call_once(|| eprintln!("vk.native_compute: binding=descriptor-heap graphics_diagnostic_sets={}; capability-selected native SPIR-V/BDA roots, graphics diagnostic does not alter compute",native.diagnostic_sets));
    } else if !bindings.is_empty() {
        static FALLBACK: std::sync::Once = std::sync::Once::new();
        FALLBACK.call_once(|| eprintln!("vk.native_compute: descriptor-set capability path; descriptor heap with 128 push-data bytes unavailable; direct SPIR-V and resident BDA roots retained"));
    }
    Program::create_native(
        &logical.device,
        cache,
        words,
        bindings,
        options,
        stage.as_ref(),
        native.map(|n| &n.heap.properties),
    )
}

impl GameRenderer {
    /// Compile immutable native jobs with independent worker caches. Only the
    /// owner installs IDs and calls progress; all jobs are joined on return.
    pub fn install_native_compute_preparation(
        &mut self,
        jobs: &[NativeComputePreparation<'_>],
        mut progress: impl FnMut(&mut Self, u64, usize, usize) -> bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut ids = std::collections::HashSet::with_capacity(jobs.len());
        for job in jobs {
            if self.programs.contains_key(&job.id) || !ids.insert(job.id) {
                return Err(Error::Phase);
            }
        }
        let logical = self.logical.clone();
        crate::gpu::game::pipeline_preparation::run(
            self,
            "native-compute",
            jobs.len(),
            |index| (!jobs[index].bindings.is_empty(), jobs[index].spirv.len()),
            |index, cache| {
                let job = &jobs[index];
                create_program(
                    &logical,
                    cache,
                    job.spirv,
                    job.bindings,
                    job.options.clone(),
                )
            },
            |owner, index, program, ready, total| {
                let id = jobs[index].id;
                owner.programs.insert(id, program);
                progress(owner, id, ready, total)
            },
            |program, device| program.destroy(device),
        )
    }

    pub(super) fn install_direct_compute(
        &mut self,
        id: u64,
        words: &[u32],
        bindings: &[graphics::DescriptorBinding],
        options: NativePipelineOptions,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.programs.contains_key(&id) {
            return Err(Error::Phase);
        }
        let program = create_program(
            &self.logical,
            &self.logical.pipeline_cache,
            words,
            bindings,
            options,
        )?;
        self.programs.insert(id, program);
        Ok(())
    }

    pub(super) fn dispatch_direct_compute(
        &mut self,
        id: u64,
        groups: [u32; 3],
        indirect: Option<graphics::IndirectBuffer>,
        roots: &NativeRoots,
        uses: &[NativeBufferUse],
        buffers: &[BufferBinding],
        images: &[graphics::ImageBinding],
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let program = self.programs.get(&id).ok_or(Error::Missing)?;
        if program.native.is_none() {
            return Err(Error::Phase);
        }
        if groups
            .iter()
            .zip(self.adapter.limits.max_compute_work_group_count)
            .any(|(&n, max)| n > max)
        {
            return Err(Error::Unsupported);
        }
        if let Some(args) = indirect {
            self.validate_indirect_buffer(args, 12)?;
        }
        let (pipeline, layout, set_layout) = (program.pipeline, program.layout, program.set_layout);
        let declared = program.bindings.clone();
        let heap_plan = program.heap.clone();
        if declared.is_empty() && (!buffers.is_empty() || !images.is_empty()) {
            return Err(Error::Pipeline);
        }
        let mut accesses = self.native_accesses(roots, uses, vk::ShaderStageFlags::COMPUTE)?;
        if let Some(args) = indirect {
            accesses.push(self.buffer_access(
                args.buffer,
                vk::PipelineStageFlags2::DRAW_INDIRECT,
                false,
            ));
        }
        let heap = heap_plan
            .as_ref()
            .map(|plan| self.native_heap_descriptors(id, plan, &declared, buffers, images))
            .transpose()?;
        let (pool, set) = if heap.is_some() || declared.is_empty() {
            (vk::DescriptorPool::null(), vk::DescriptorSet::null())
        } else {
            self.resource_descriptors(set_layout, &declared, buffers, images)?
        };
        let result = (|| {
            accesses.extend(self.descriptor_accesses(&declared, buffers, images));
            let command = self.begin_graphics()?;
            self.counter_prepare(command)?;
            self.order_accesses(command, accesses);
            if let Some(heap) = &heap {
                let native = self.logical.native_graphics.as_ref().ok_or(Error::Phase)?;
                let publication = vk::MemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::HOST)
                    .src_access_mask(vk::AccessFlags2::HOST_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .dst_access_mask(
                        crate::gpu::descriptor_heap::HEAP_READ | vk::AccessFlags2::SHADER_READ,
                    );
                unsafe {
                    self.logical.device.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default().memory_barriers(&[publication]),
                    );
                    heap.bind(&native.heap, command);
                }
            }
            self.counter_begin(command, false, false)?;
            let profile = self.profile_prepare(command, || {
                format!(
                    "kind=native-dispatch program={id:#x} groups={groups:?} indirect={indirect:?}"
                )
            })?;
            unsafe {
                self.logical.device.cmd_bind_pipeline(
                    command,
                    vk::PipelineBindPoint::COMPUTE,
                    pipeline,
                );
                if set != vk::DescriptorSet::null() {
                    self.logical.device.cmd_bind_descriptor_sets(
                        command,
                        vk::PipelineBindPoint::COMPUTE,
                        layout,
                        0,
                        &[set],
                        &[],
                    );
                }
            }
            self.push_native_roots(
                command,
                layout,
                vk::ShaderStageFlags::COMPUTE,
                roots,
                heap.is_some(),
            )?;
            self.profile_start(command, &profile);
            unsafe {
                if let Some(args) = indirect {
                    self.logical.device.cmd_dispatch_indirect(
                        command,
                        self.buffers[&args.buffer].buffer,
                        args.offset,
                    );
                } else {
                    self.logical
                        .device
                        .cmd_dispatch(command, groups[0], groups[1], groups[2]);
                }
            }
            self.profile_end(command, profile);
            self.counter_end(command, false, false)?;
            self.finish_graphics()?;
            self.retain_counter_segment()
        })();
        if let Some(heap) = heap {
            self.defer_release(move |_| drop(heap));
        }
        if pool != vk::DescriptorPool::null() {
            self.defer_release(move |device| unsafe { device.destroy_descriptor_pool(pool, None) });
        }
        result?;
        self.note_texel_bindings(images, &declared)?;
        self.note_buffer_ranges(
            uses.iter()
                .map(|u| (u.buffer, u.offset, u.size))
                .chain(buffers.iter().map(|b| (b.buffer, b.offset, b.size))),
        )?;
        if let Some(args) = indirect {
            self.note_buffer_ranges([(args.buffer, args.offset, 12)])?;
        }
        self.compute_written_images(images, &declared)
    }
}
