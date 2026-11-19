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
                &mut self.active.ssbos[binding.stage][..]
            } else {
                &mut self.active.ubos[binding.stage][..]
            };
            let target = &mut array[binding.slot];
            let next = Range {
                address: binding.range.address.value(),
                size: binding.range.size,
            };
            let changed = (target.address, target.size) != (next.address, next.size);
            *target = next;
            self.active
                .native_bank_bytes
                .buffers_changed(binding.stage, changed);
        }
        for root in &registers.roots {
            let stages: &[usize] = if root.group == 1 {
                &[5]
            } else {
                &[0, 1, 2, 3, 4, 6, 7]
            };
            for &stage in stages {
                let target = &mut self.active.roots[stage][root.table]
                    [root.first..root.first + root.values.len()];
                let changed = target != &root.values[..];
                target.copy_from_slice(&root.values);
                self.active
                    .native_bank_bytes
                    .roots_changed(stage, root.table, changed);
            }
        }
        for binding in &registers.handles {
            let array: &mut [u64] = match binding.group {
                2 => &mut self.active.images.images[binding.table],
                1 => &mut self.active.images.samplers[binding.table],
                _ => &mut self.active.images.textures[binding.table],
            };
            let target = &mut array[binding.first..binding.first + binding.values.len()];
            let changed = target != &binding.values[..];
            target.copy_from_slice(&binding.values);
            self.active.native_bank_bytes.handles_changed(
                binding.table,
                binding.group == 1,
                changed,
            );
        }
        if let Some(pool) = registers.pools[0] {
            self.active.images.texture_pool = Some(pool);
        }
        if let Some(pool) = registers.pools[1] {
            self.active.images.sampler_pool = Some(pool);
        }
        if let Some(graphics) = &registers.graphics {
            self.apply_graphics_registers(graphics);
        }
    }
}
