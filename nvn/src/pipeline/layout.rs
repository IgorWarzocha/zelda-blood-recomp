use super::*;

impl BindingLayout {
    /// Reserve capacity on a changed graphics assembly, never per draw on a
    /// retained assembly. The directory, not this reservation, controls lookup.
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
