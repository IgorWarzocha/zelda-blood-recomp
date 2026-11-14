//! Publish native shared memory under the module's selected memory model.
use super::*;

impl Gen {
    /// Task payload forbids NonPrivatePointer operands. Its U32 atomic accesses
    /// are explicitly permitted by EXT_mesh_shader and inherently non-private.
    pub(in crate::emit) fn coherent_load(&mut self, ty: u32, pointer: u32, storage: u32) -> u32 {
        if self.vulkan_memory_model && storage == 5402 {
            assert_eq!(ty, self.uint_ty, "task payload words must be U32");
            let scope = self.uconst(2);
            let semantics = self.memory_semantics(0x102);
            self.module.with_id(227, ty, &[pointer, scope, semantics])
        } else if self.vulkan_memory_model && storage == 4 {
            let scope = self.uconst(2);
            self.module.load_visible(ty, pointer, scope)
        } else {
            self.module.load(ty, pointer)
        }
    }

    /// Match the load's storage-class boundary, retaining payload publication
    /// without attaching illegal pointer operands to TaskPayloadWorkgroupEXT.
    pub(in crate::emit) fn coherent_store(&mut self, pointer: u32, value: u32, storage: u32) {
        if self.vulkan_memory_model && storage == 5402 {
            let scope = self.uconst(2);
            let semantics = self.memory_semantics(0x104);
            self.module.code(228, &[pointer, scope, semantics, value]);
        } else if self.vulkan_memory_model && storage == 4 {
            let scope = self.uconst(2);
            self.module.store_available(pointer, value, scope)
        } else {
            self.module.store(pointer, value)
        }
    }

    /// Cooperative-matrix scratch load. The scratch variable is workgroup memory.
    pub(in crate::emit) fn cooperative_matrix_load(
        &mut self,
        ty: u32,
        pointer: u32,
        layout: u32,
        stride: u32,
    ) -> u32 {
        if self.vulkan_memory_model {
            let scope = self.uconst(2);
            self.module
                .with_id(4457, ty, &[pointer, layout, stride, 0x30, scope])
        } else {
            self.module.with_id(4457, ty, &[pointer, layout, stride])
        }
    }

    /// Cooperative-matrix scratch store. Available to the workgroup under the
    /// Vulkan memory model.
    pub(in crate::emit) fn cooperative_matrix_store(
        &mut self,
        pointer: u32,
        value: u32,
        stride: u32,
    ) {
        if self.vulkan_memory_model {
            let scope = self.uconst(2);
            self.module
                .code(4458, &[pointer, value, self.zero, stride, 0x28, scope]);
        } else {
            self.module.code(4458, &[pointer, value, self.zero, stride]);
        }
    }

    /// Acquire and release semantics. Under the Vulkan memory model a barrier
    /// or atomic also makes the writes it orders available and visible.
    pub(in crate::emit) fn memory_semantics(&mut self, base: u32) -> u32 {
        let mut mask = base;
        if self.vulkan_memory_model {
            if base & (0x4 | 0x8 | 0x10) != 0 {
                mask |= 0x2000;
            }
            if base & (0x2 | 0x8 | 0x10) != 0 {
                mask |= 0x4000;
            }
        }
        self.uconst(mask)
    }

    pub(super) fn shared_rmw_semantics(&mut self) -> (u32, u32, u32) {
        if self.vulkan_memory_model {
            // CAS success must retain the failure path's acquire ordering
            // while also publishing the modified packed word.
            (
                self.memory_semantics(0x102),
                self.memory_semantics(0x108),
                self.memory_semantics(0x102),
            )
        } else {
            let relaxed = self.uconst(0);
            (relaxed, relaxed, relaxed)
        }
    }
}
