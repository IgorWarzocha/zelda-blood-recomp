//! Apply a published register program without entering resource/operation replay.
use super::{Executor, Range};
use crate::recording::Registers;

impl Executor {
    pub(super) fn apply_registers(&mut self, registers: &Registers) {
        self.guest_operation_recorded = false;
        self.canonical_pause = None;
        self.clear_operation_textures();
        self.apply_binding_registers(registers);
    }

    pub(super) fn apply_binding_registers(&mut self, registers: &Registers) {
        for binding in &registers.buffers {
            let array = if binding.storage {
                &mut self.ssbos[binding.stage][..]
            } else {
                &mut self.ubos[binding.stage][..]
            };
            array[binding.slot] = Range {
                address: binding.range.address.value(),
                size: binding.range.size,
            };
        }
        for root in &registers.roots {
            let stages: &[usize] = if root.group == 1 {
                &[5]
            } else {
                &[0, 1, 2, 3, 4, 6, 7]
            };
            for &stage in stages {
                self.roots[stage][root.table][root.first..root.first + root.values.len()]
                    .copy_from_slice(&root.values);
            }
        }
        for binding in &registers.handles {
            let array: &mut [u64] = match binding.group {
                2 => &mut self.images.images[binding.table],
                1 => &mut self.images.samplers[binding.table],
                _ => &mut self.images.textures[binding.table],
            };
            array[binding.first..binding.first + binding.values.len()]
                .copy_from_slice(&binding.values);
        }
        if let Some(pool) = registers.pools[0] {
            self.images.texture_pool = Some(pool);
        }
        if let Some(pool) = registers.pools[1] {
            self.images.sampler_pool = Some(pool);
        }
        if let Some(graphics) = &registers.graphics {
            self.apply_graphics_registers(graphics);
        }
    }
}
