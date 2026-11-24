//! Direct compute uses the same queue, resource ledger and physical retirement.
use super::*;
use crate::gpu::game::pipeline::Program;
use crate::gpu::game::shader_admission::{admit_module, valid_header};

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
    let native = logical
        .native_graphics
        .as_ref()
        .filter(|n| !bindings.is_empty() && n.heap.properties.max_push_data >= NATIVE_HEAP_END);
    let module = admit_module(
        words,
        native.is_some(),
        Some(ShaderAdmission::new(
            valid_header(words),
            vk::ShaderStageFlags::COMPUTE,
            &options,
            logical,
        )),
    );
    let gate = module.native.as_ref().expect("native shader admission");
    gate.hardware()?;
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
    let stage = native
        .map(|_| {
            graphics::heap::native_stage(
                vk::ShaderStageFlags::COMPUTE,
                &module,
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
        logical,
        cache,
        words,
        bindings,
        options,
        gate.entry,
        module.local_size,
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
        let mut permit = if options.cache_only {
            None
        } else {
            Some(
                platform::memory::CompilationPermit::try_acquire_driver_for(
                    words.len(),
                    platform::memory::DriverKind::Compute,
                )
                .map_err(|error| {
                    eprintln!("vk: live compute admission failed id={id}: {error}");
                    Error::Memory
                })?,
            )
        };
        let shard = self.logical.pipeline_cache.shader_artifact(
            &self.logical.device,
            [(vk::ShaderStageFlags::COMPUTE, words)],
        )?;
        let program = create_program(&self.logical, shard.cache(), words, bindings, options)?;
        drop(shard);
        if let Some(permit) = &mut permit {
            permit.driver_completed();
        }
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
            accesses.push(self.buffer_range_access(
                args.buffer,
                args.offset,
                12,
                vk::PipelineStageFlags2::DRAW_INDIRECT,
                false,
            ));
        }
        let (lease, heap, mut descriptor_uses) = if let Some(plan) = &heap_plan {
            let (heap, uses) =
                self.native_heap_descriptors(id, plan, &declared, buffers, images)?;
            (None, Some(heap), uses)
        } else if declared.is_empty() {
            (None, None, Default::default())
        } else {
            let (lease, uses) =
                self.resource_descriptors(set_layout, &declared, buffers, images)?;
            (Some(lease), None, uses)
        };
        let set = lease
            .as_ref()
            .map_or(vk::DescriptorSet::null(), |lease| lease.set);
        let result = (|| {
            accesses.append(&mut descriptor_uses.accesses);
            let command = self.begin_graphics()?;
            self.order_accesses(command, accesses);
            if let Some(heap) = &heap {
                let native = self.logical.native_graphics.as_ref().ok_or(Error::Phase)?;
                unsafe {
                    heap.bind(&native.heap, command);
                }
            }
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
            self.finish_graphics()
        })();
        if let Some(heap) = heap {
            self.defer_release(move |_| drop(heap));
        }
        if let Some(lease) = lease {
            self.retain_descriptor_set(lease);
        }
        result?;
        descriptor_uses.note_texels(self)?;
        self.note_buffer_ranges(
            uses.iter()
                .map(|u| (u.buffer, u.offset, u.size))
                .chain(buffers.iter().map(|b| (b.buffer, b.offset, b.size))),
        )?;
        if let Some(args) = indirect {
            self.note_buffer_ranges([(args.buffer, args.offset, 12)])?;
        }
        descriptor_uses.written_images(self)
    }
}
