//! Select compact sampler behaviour once before typed image dispatch.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Policy {
    pub bits: u32,
    pub legacy_axes: u32,
    pub mirror_axes: u32,
}

fn encode(modes: [u8; 3]) -> u32 {
    SamplerBinding::encode_policy(modes)
}

impl Gen {
    pub(in crate::emit::native) fn native_sampler_policy(
        &mut self,
        sampler: &SamplerBinding,
        element: u32,
        range: super::super::images::Range,
        handle: u32,
        retained_policy: Option<u32>,
    ) -> Policy {
        if sampler.uses_runtime_map_policy() {
            return Policy {
                bits: retained_policy.unwrap_or_else(|| {
                    self.native_image_map_word(range, handle, SAMPLER_POLICY_MAP_WORD)
                }),
                // Every software path must exist independently of this draw's
                // actual modes. Only executed supported samples reach the GPU.
                legacy_axes: 7,
                mirror_axes: 7,
            };
        }
        let mut runs = Vec::new();
        let mut union = 0;
        for (index, &modes) in sampler
            .address_modes
            .iter()
            .take(sampler.count as usize)
            .enumerate()
        {
            let bits = encode(modes);
            union |= bits;
            if runs.last().is_none_or(|&(_, old)| old != bits) {
                runs.push((index as u32, bits));
            }
        }
        let legacy_axes = (union >> 16) & 7;
        let mirror_axes = (union >> 20) & 7;
        let bits = if legacy_axes | mirror_axes == 0 {
            self.zero
        } else {
            self.native_sampler_policy_tree(element, &runs)
        };
        Policy {
            bits,
            legacy_axes,
            mirror_axes,
        }
    }

    fn native_sampler_policy_tree(&mut self, element: u32, runs: &[(u32, u32)]) -> u32 {
        if runs.len() == 1 {
            return self.uconst(runs[0].1);
        }
        let middle = runs.len() / 2;
        let boundary = self.uconst(runs[middle].0);
        let lower = self.module.with_id(176, self.bool_ty, &[element, boundary]);
        let left = self.module.id();
        let right = self.module.id();
        let left_done = self.module.id();
        let right_done = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(lower, left, right);
        self.module.label_id(left);
        let a = self.native_sampler_policy_tree(element, &runs[..middle]);
        self.module.branch(left_done);
        self.module.label_id(left_done);
        self.module.branch(done);
        self.module.label_id(right);
        let b = self.native_sampler_policy_tree(element, &runs[middle..]);
        self.module.branch(right_done);
        self.module.label_id(right_done);
        self.module.branch(done);
        self.module.label_id(done);
        self.module
            .with_id(245, self.uint_ty, &[a, left_done, b, right_done])
    }
}
