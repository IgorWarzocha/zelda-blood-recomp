//! Native memory spaces and addressing, without flattening guest allocations.
use super::*;
use crate::instruction::Word;
use rspirv2::core::inst::{OpControlBarrier, OpMemoryBarrier};
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::{IdMemorySemantics, IdRef, IdScope};

impl Gen {
    pub(in crate::emit) fn native_uniform(&mut self, register: u32) -> u32 {
        if register == 63 {
            self.zero
        } else {
            self.module.load(self.uint_ty, self.urs[register as usize])
        }
    }

    /// Scope-aware barrier memory classes: omit `WorkgroupMemory (0x100)`
    /// outside workgroup stages, omit `UniformMemory (0x40)` when the shader
    /// has no relevant global memory accesses, and omit `ImageMemory (0x800)`
    /// when the shader has no relevant storage image accesses.
    fn barrier_memory_mask(&self, workgroup_only: bool) -> Option<u32> {
        let has_workgroup = matches!(
            self.stage,
            Stage::Compute | Stage::Task | Stage::Mesh | Stage::TessControl
        );
        let mut mask = if has_workgroup { 0x100 } else { 0 }; // WorkgroupMemory
        if let Some(native) = self.native.as_ref() {
            let need_uniform = if workgroup_only {
                native.global_writes
            } else {
                native.global_access
            };
            if need_uniform {
                mask |= 0x40; // UniformMemory
            }
            let need_image = if workgroup_only {
                native.images.iter().any(|i| {
                    i.binding.kind == ImageKind::Storage && i.binding.access & ACCESS_WRITE != 0
                })
            } else {
                native
                    .images
                    .iter()
                    .any(|i| i.binding.kind == ImageKind::Storage)
            };
            if need_image {
                mask |= 0x800; // ImageMemory
            }
        } else if !workgroup_only {
            mask |= 0x40 | 0x800;
        }
        (mask != 0).then_some(mask)
    }

    pub(super) fn native_barrier(&mut self, word: Word) -> Result<(), Error> {
        let op = word.opcode();
        if op == 0x9ab {
            // ERRBAR is an Ampere trap/exception barrier and orders no memory.
            return Ok(());
        }
        if matches!(op, 0x91a | 0x9af) {
            if word.word(0) != 0x7000 | op
                || word.word(2) != 0
                || (op == 0x91a && word.word(1) & !0x7fff != 0x8000)
                || (op == 0x9af && word.word(1) != 0)
            {
                return Err(self.native_mode(word));
            }
            // LDGDEPBAR / DEPBAR track async LDGSTS groups, which are already
            // lowered synchronously via ordinary loads/stores in instruction order.
            return Ok(());
        }
        if op == 0xb1d {
            if word.word(1) != 0 || word.word(2) & !0x10000 != 0 || word.predicate() != 7 {
                return Err(self.native_mode(word));
            }
            let workgroup = self.uconst(2);
            let semantics = match self.barrier_memory_mask(true) {
                Some(mask) => self.memory_semantics(mask | 0x8), // AcquireRelease
                None => self.zero,
            };
            self.module.emit(OpControlBarrier {
                execution: IdScope::from(workgroup),
                memory: IdScope::from(workgroup),
                semantics: IdMemorySemantics::from(semantics),
            });
        } else if op == 0x992 {
            let scope = word.bits(76, 3);
            if word.word(1) != 0 || word.word(2) != scope << 12 || !matches!(scope, 0 | 2 | 3 | 5) {
                return Err(self.native_mode(word));
            }
            let scope = if scope == 0 { 2 } else { 1 };
            self.native_fence(scope);
        } else {
            return Err(self.native_mode(word));
        }
        Ok(())
    }

    pub(in crate::emit) fn subgroup_shared_barrier(&mut self) {
        // Subgroup scope: other warps may not reach this load, so a workgroup
        // barrier would wait for invocations that never arrive.
        let scope = self.uconst(3);
        let semantics = self.memory_semantics(0x108);
        self.module.emit(OpControlBarrier {
            execution: IdScope::from(scope),
            memory: IdScope::from(scope),
            semantics: IdMemorySemantics::from(semantics),
        });
    }

    pub(super) fn native_fence(&mut self, scope: u32) {
        // Vertex/fragment invocations have no Vulkan workgroup. Widen a
        // native CTA fence to device scope rather than emit an illegal scope.
        let has_workgroup = matches!(
            self.stage,
            Stage::Compute | Stage::Task | Stage::Mesh | Stage::TessControl
        );
        let mut effective = if scope == 2 && !has_workgroup {
            1
        } else {
            scope
        };
        let Some(mask) = self.barrier_memory_mask(effective == 2) else {
            return;
        };
        // Workgroup memory cannot be observed across workgroups; keep workgroup
        // scope when no global or storage-image classes require device scope.
        if mask == 0x100 {
            effective = 2;
        }
        let scope_id = self.uconst(effective);
        let semantics = self.memory_semantics(mask | 0x8); // AcquireRelease
        self.module.emit(OpMemoryBarrier {
            memory: IdScope::from(scope_id),
            semantics: IdMemorySemantics::from(semantics),
        });
    }

    pub(super) fn native_local(&mut self, word: Word) -> Result<(), Error> {
        let Some(native) = &self.native else {
            return Err(self.native_mode(word));
        };
        let shared = matches!(word.opcode(), 0x388 | 0x984 | 0x988);
        let (space, pointer_ty, size, site) = if shared {
            (
                native.shared,
                native.shared_pointer,
                native.shared_bytes,
                native.site,
            )
        } else {
            (
                native.local,
                native.local_pointer,
                native.local_bytes,
                native.site,
            )
        };
        let store = !matches!(word.opcode(), 0x983 | 0x984);
        let kind = word.bits(73, 3);
        if kind > 6 || space == 0 {
            return Err(self.native_mode(word));
        }
        let components = if kind < 4 { 1 } else { 1 << (kind - 4) };
        let bytes = if kind < 2 {
            1
        } else if kind < 4 {
            2
        } else {
            4
        };
        let data = word.bits(if store { 32 } else { 16 }, 8) as u8;
        let base_reg = word.bits(24, 8) as u8;
        let has_uniform = word.bits(91, 1) != 0;
        let uniform_reg = if has_uniform {
            word.bits(if store { 64 } else { 32 }, 6)
        } else {
            63
        };
        let offset_imm = word.bits(40, 24);
        let extent = bytes * components;
        let static_offset = (base_reg == 255 && uniform_reg == 63).then_some(offset_imm);
        let statically_in_bounds =
            static_offset.is_some_and(|off| size >= extent && off <= size - extent);
        let (address, done) = if statically_in_bounds {
            (self.uconst(offset_imm), None)
        } else {
            let mut base = self.reg(base_reg);
            if shared && word.bits(78, 2) != 0 {
                let shift = self.uconst(word.bits(78, 2) + 1);
                base = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, base, shift);
            }
            if has_uniform {
                let value = self.native_uniform(uniform_reg);
                base = spv_binary!(self.module, OpIAdd, self.uint_ty, base, value);
            }
            let offset = self.uconst(offset_imm);
            let address = spv_binary!(self.module, OpIAdd, self.uint_ty, base, offset);
            let valid = if size >= extent {
                let limit = self.uconst(size - extent);
                spv_binary!(self.module, OpULessThanEqual, self.bool_ty, address, limit)
            } else {
                self.false_id
            };
            let body = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            if self.native_fault_reporting() {
                let fault = self.module.id();
                self.module.branch_cond(valid, body, fault);
                self.module.label_id(fault);
                let guest = self.native_widen(address);
                self.native_fault(
                    guest,
                    extent,
                    if store { ACCESS_WRITE } else { ACCESS_READ }
                        | if shared { ACCESS_SHARED } else { ACCESS_LOCAL },
                    site,
                );
                self.module.branch(done);
            } else {
                self.module.branch_cond(valid, body, done);
            }
            self.module.label_id(body);
            (address, Some(done))
        };
        for component in 0..components {
            let (at, index) = if let Some(static_off) = static_offset {
                let byte = static_off + component * bytes;
                (self.uconst(byte), self.uconst(byte >> 2))
            } else {
                let bump = self.uconst(component * bytes);
                let at = spv_binary!(self.module, OpIAdd, self.uint_ty, address, bump);
                let two = self.uconst(2);
                let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, at, two);
                (at, index)
            };
            let pointer = self.module.access_chain(pointer_ty, space, &[index]);
            if store {
                let value = if data == 255 {
                    self.zero
                } else {
                    self.reg(data + component as u8)
                };
                if bytes == 4 {
                    self.coherent_store(
                        pointer,
                        value,
                        if shared {
                            StorageClass::Workgroup
                        } else {
                            StorageClass::Private
                        },
                    );
                } else {
                    self.native_subword_store(pointer, at, value, bytes, shared);
                }
            } else if data != 255 {
                let mut value = if shared && bytes < 4 {
                    let scope = self.uconst(2);
                    let semantics = self.shared_rmw_semantics().0;
                    spv_result!(self.module, OpAtomicLoad, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics))
                } else {
                    self.coherent_load(
                        self.uint_ty,
                        pointer,
                        if shared {
                            StorageClass::Workgroup
                        } else {
                            StorageClass::Private
                        },
                    )
                };
                if bytes < 4 {
                    let three = self.uconst(3);
                    let lane = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, at, three);
                    let shift =
                        spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, lane, three);
                    value =
                        spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, value, shift);
                    let mask = self.uconst(if bytes == 1 { 0xff } else { 0xffff });
                    value = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask);
                    if kind == 1 || kind == 3 {
                        value = self.sign_extend(value, bytes as u8);
                    }
                }
                self.write(Dest::Reg(data + component as u8), value, Guard::always());
            }
        }
        if let Some(done) = done {
            self.module.branch(done);
            self.module.label_id(done);
        }
        Ok(())
    }

    fn native_subword_store(
        &mut self,
        pointer: u32,
        address: u32,
        value: u32,
        bytes: u32,
        shared: bool,
    ) {
        let three = self.uconst(3);
        let lane = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, address, three);
        let shift = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, lane, three);
        let mask = self.uconst(if bytes == 1 { 0xff } else { 0xffff });
        let value = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, value, mask);
        let bits = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, value, shift);
        let mask = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, mask, shift);
        let keep = spv_unary!(self.module, OpNot, self.uint_ty, mask);
        if !shared {
            let old = self.module.load(self.uint_ty, pointer);
            let kept = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, old, keep);
            let value = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, kept, bits);
            self.module.store(pointer, value);
            return;
        }
        let scope = self.uconst(2);
        let (load_semantics, success_semantics, failure_semantics) = self.shared_rmw_semantics();
        let seen = self.native.as_ref().unwrap().cas_seen;
        let initial = spv_result!(self.module, OpAtomicLoad, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(load_semantics));
        self.store(seen, initial);
        let head = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let old = self.module.load(self.uint_ty, seen);
        let kept = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, old, keep);
        let value = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, kept, bits);
        let observed = spv_result!(self.module, OpAtomicCompareExchange, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), equal: IdMemorySemantics::from(success_semantics), unequal: IdMemorySemantics::from(failure_semantics), value: IdRef::from(value), comparator: IdRef::from(old));
        self.store(seen, observed);
        let success = spv_binary!(self.module, OpIEqual, self.bool_ty, observed, old);
        self.module.loop_merge(done, next);
        self.module.branch_cond(success, done, next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
    }
}
