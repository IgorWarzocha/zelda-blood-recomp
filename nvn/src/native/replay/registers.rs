//! Apply a published register program without entering resource/operation replay.
use super::{Executor, Range};
use crate::recording::Registers;

impl Executor {
    /// A proven no-op setter run does not change either generated row's
    /// inherited bindings. Unknown graphics patches remain a serial boundary.
    pub(super) fn draw_pair_registers_unchanged(&self, registers: &Registers) -> bool {
        registers.graphics.is_none()
            && registers.pools[0].is_none_or(|pool| self.images.texture_pool == Some(pool))
            && registers.pools[1].is_none_or(|pool| self.images.sampler_pool == Some(pool))
            && registers.buffers.iter().all(|binding| {
                let old = if binding.storage {
                    self.ssbos[binding.stage][binding.slot]
                } else {
                    self.ubos[binding.stage][binding.slot]
                };
                (old.address, old.size) == (binding.range.address.value(), binding.range.size)
            })
            && registers.roots.iter().all(|root| {
                let stages: &[usize] = if root.group == 1 {
                    &[5]
                } else {
                    &[0, 1, 2, 3, 4, 6, 7]
                };
                stages.iter().all(|&stage| {
                    self.roots[stage][root.table][root.first..root.first + root.values.len()]
                        == *root.values
                })
            })
            && registers.handles.iter().all(|binding| {
                let current: &[u64] = match binding.group {
                    2 => &self.images.images[binding.table],
                    1 => &self.images.samplers[binding.table],
                    _ => &self.images.textures[binding.table],
                };
                current[binding.first..binding.first + binding.values.len()] == *binding.values
            })
    }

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
            let target = &mut array[binding.slot];
            let next = Range {
                address: binding.range.address.value(),
                size: binding.range.size,
            };
            let changed = (target.address, target.size) != (next.address, next.size);
            *target = next;
            self.native_bank_bytes
                .buffers_changed(binding.stage, changed);
        }
        for root in &registers.roots {
            let stages: &[usize] = if root.group == 1 {
                &[5]
            } else {
                &[0, 1, 2, 3, 4, 6, 7]
            };
            for &stage in stages {
                let target =
                    &mut self.roots[stage][root.table][root.first..root.first + root.values.len()];
                let changed = target != &root.values[..];
                target.copy_from_slice(&root.values);
                self.native_bank_bytes
                    .roots_changed(stage, root.table, changed);
            }
        }
        for binding in &registers.handles {
            let array: &mut [u64] = match binding.group {
                2 => &mut self.images.images[binding.table],
                1 => &mut self.images.samplers[binding.table],
                _ => &mut self.images.textures[binding.table],
            };
            let target = &mut array[binding.first..binding.first + binding.values.len()];
            let changed = target != &binding.values[..];
            target.copy_from_slice(&binding.values);
            self.native_bank_bytes
                .handles_changed(binding.table, binding.group == 1, changed);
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
