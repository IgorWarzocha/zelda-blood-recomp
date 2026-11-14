//! Select compact sampler behaviour once before typed image dispatch.
use super::*;

#[derive(Clone, Copy)]
pub(in crate::emit::native) struct Policy {
    pub bits: u32,
    pub legacy_axes: u32,
    pub mirror_axes: u32,
}

fn encode(modes: [u8; 3]) -> u32 {
    // Low 16 bits preserve the original fault payload even for unknown u8 modes.
    let raw = u32::from(modes[0]) | (u32::from(modes[1]) << 3) | (u32::from(modes[2]) << 6);
    modes.iter().enumerate().fold(raw, |bits, (axis, &mode)| {
        bits | (u32::from(matches!(mode, 0 | 2)) << (16 + axis))
            | (u32::from(mode == 4) << (20 + axis))
    })
}

impl Gen {
    pub(in crate::emit::native) fn native_sampler_policy(
        &mut self,
        sampler: &SamplerBinding,
        element: u32,
    ) -> Policy {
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
        if runs.is_empty() {
            runs.push((0, encode([7; 3])));
        } else if sampler.address_modes.len() < sampler.count as usize {
            // Unspecified elements had no software wrap transform or fault.
            let bits = encode([7; 3]);
            if runs.last().unwrap().1 != bits {
                runs.push((sampler.address_modes.len() as u32, bits));
            }
        }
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
