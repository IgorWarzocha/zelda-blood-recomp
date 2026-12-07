use super::*;

impl BindingLayout {
    /// Sampled launch counts are not part of the executable. Any compute shader
    /// with a runtime direct-indexed binding must stay on the descriptor heap.
    pub(crate) fn compute_heap(rows: &[Self], caps: &crate::GpuCaps) -> bool {
        use vk::DescriptorType as T;
        caps.graphics_descriptor_heap
            && rows.iter().any(|row| row.runtime)
            && rows.iter().all(|row| {
                row.stages == vk::ShaderStageFlags::COMPUTE
                    && matches!(
                        row.kind,
                        T::SAMPLED_IMAGE
                            | T::STORAGE_IMAGE
                            | T::SAMPLER
                            | T::UNIFORM_BUFFER
                            | T::STORAGE_BUFFER
                    )
            })
    }

    pub(crate) fn heap_row(self) -> Self {
        Self {
            count: if self.runtime { 0 } else { self.count },
            ..self
        }
    }

    /// Exactly the executable schema. A heap's base offsets and runtime
    /// capacities belong to the launch, not to the native pipeline.
    pub fn graphics_schema(rows: &[Self], caps: &crate::GpuCaps) -> Arc<[Self]> {
        let mut rows = rows.to_vec();
        if caps.graphics_descriptor_heap {
            for binding in rows.iter_mut().filter(|binding| binding.runtime) {
                *binding = binding.heap_row();
            }
        } else {
            Self::bucket_arrays(&mut rows, caps);
        }
        rows.into()
    }

    /// Compute pipeline schema: runtime bindings collapse to count 0 when the
    /// compute heap route applies; storage-only compute keeps exact counts.
    pub fn compute_schema(rows: &[Self], caps: &crate::GpuCaps) -> Arc<[Self]> {
        if !Self::compute_heap(rows, caps) {
            return Arc::from(rows);
        }
        rows.iter().map(|row| row.heap_row()).collect()
    }

    /// Combine per-stage graphics binding layouts into one executable schema.
    pub fn graphics_combination(
        stages: [Option<&[Self]>; 4],
        caps: &crate::GpuCaps,
    ) -> Arc<[Self]> {
        let rows: Vec<_> = stages
            .into_iter()
            .flatten()
            .flat_map(|stage| stage.iter().copied())
            .collect();
        Self::graphics_schema(&rows, caps)
    }

    /// Reserve capacity once in the original stage combination's scalar schema.
    /// The invocation directory, not this reservation, controls lookup.
    pub fn bucket_arrays(rows: &mut [Self], caps: &crate::GpuCaps) {
        if !caps.partial_descriptors || !rows.iter().any(|b| b.runtime) {
            return;
        }
        let mut set = [0u64; 2];
        let mut stage = [[0u64; 3]; 32];
        for b in rows.iter() {
            let Some(count) = capacity(b) else { return };
            let kind =
                match b.kind {
                    vk::DescriptorType::SAMPLER => Some(0),
                    vk::DescriptorType::SAMPLED_IMAGE
                    | vk::DescriptorType::UNIFORM_TEXEL_BUFFER => Some(1),
                    vk::DescriptorType::STORAGE_IMAGE
                    | vk::DescriptorType::STORAGE_TEXEL_BUFFER => None,
                    _ => return,
                };
            let n = u64::from(count);
            if let Some(k) = kind {
                set[k] += n;
            }
            let mut stages = b.stages.as_raw();
            while stages != 0 {
                let totals = &mut stage[stages.trailing_zeros() as usize];
                if let Some(k) = kind {
                    totals[k] += n;
                }
                totals[2] += n;
                stages &= stages - 1;
            }
        }
        let l = &caps.limits;
        if set[0] > l.max_descriptor_set_samplers.into()
            || set[1] > l.max_descriptor_set_sampled_images.into()
            || stage.iter().any(|s| {
                s[0] > l.max_per_stage_descriptor_samplers.into()
                    || s[1] > l.max_per_stage_descriptor_sampled_images.into()
                    || s[2] > l.max_per_stage_resources.into()
            })
        {
            return; // Only the spare capacity is optional.
        }
        for b in rows {
            b.count = capacity(b).unwrap();
        }
    }
}

fn capacity(b: &BindingLayout) -> Option<u32> {
    if b.runtime {
        b.count.checked_next_power_of_two()
    } else {
        Some(b.count)
    }
}

pub(super) fn sets_layout(
    ctx: &Context,
    slots: &BTreeMap<u32, BindingLayout>,
    stages: vk::ShaderStageFlags,
) -> Result<(vk::DescriptorSetLayout, vk::PipelineLayout), Error> {
    let mut rows = Vec::with_capacity(slots.len());
    let mut flags = Vec::with_capacity(slots.len());
    for b in slots.values() {
        rows.push(
            vk::DescriptorSetLayoutBinding::default()
                .binding(b.binding)
                .descriptor_type(b.kind)
                .descriptor_count(b.count)
                .stage_flags(b.stages),
        );
        flags.push(if b.runtime && ctx.caps.partial_descriptors {
            vk::DescriptorBindingFlags::PARTIALLY_BOUND
        } else {
            vk::DescriptorBindingFlags::empty()
        });
    }
    let mut flag_info =
        vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
    let set = unsafe {
        ctx.vk.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default()
                .bindings(&rows)
                .push_next(&mut flag_info),
            None,
        )
    }?;
    let range = [vk::PushConstantRange::default()
        .stage_flags(stages)
        .size(64)];
    let sets = [set];
    let layout = match unsafe {
        ctx.vk.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&sets)
                .push_constant_ranges(&range),
            None,
        )
    } {
        Ok(l) => l,
        Err(e) => {
            unsafe { ctx.vk.destroy_descriptor_set_layout(set, None) };
            return Err(e.into());
        }
    };
    Ok((set, layout))
}
