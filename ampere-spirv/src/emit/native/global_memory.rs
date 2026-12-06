//! Guest global addresses, admitted vector accesses and exact scalar fallbacks.
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::MemoryAccess;
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::LiteralInteger;
use rspirv2::operand::{IdRef, IdScope};

impl Gen {
    fn native_global_address(&mut self, word: Word, store: bool) -> Result<u32, Error> {
        let uniform = matches!(word.opcode(), 0x981 | 0x986);
        let descriptor = uniform && word.bits(76, 1) != 0;
        let register64 = word.bits(if uniform { 90 } else { 72 }, 1) != 0;
        let uniform64 = uniform && !descriptor && word.bits(72, 1) != 0;
        let reg = word.bits(24, 8) as u8;
        let low = self.reg(reg);
        let high = if register64 && reg != 255 {
            self.reg(reg + 1)
        } else {
            self.zero
        };
        let ur = if uniform && !descriptor {
            word.bits(if store { 64 } else { 32 }, 6)
        } else {
            63
        };
        let ur_low = self.native_uniform(ur);
        let ur_high = if uniform64 && ur != 63 {
            self.native_uniform(ur + 1)
        } else {
            self.zero
        };
        let offset = (word.word(1) as i32) >> 8;
        if !register64 && !uniform64 {
            let sum = spv_binary!(self.module, OpIAdd, self.uint_ty, low, ur_low);
            let offset = self.uconst(offset as u32);
            let sum = spv_binary!(self.module, OpIAdd, self.uint_ty, sum, offset);
            Ok(self.native_widen(sum))
        } else {
            let reg = self.native_pair(low, high);
            let ur = self.native_pair(ur_low, ur_high);
            let address = self.native_add(reg, ur);
            let offset = self.native_u64(offset as i64 as u64);
            Ok(self.native_add(address, offset))
        }
    }

    pub(super) fn native_global(&mut self, word: Word) -> Result<(), Error> {
        if self.native.is_none() {
            return Err(self.native_mode(word));
        }
        let op = word.opcode();
        let store = matches!(op, 0x386 | 0x986);
        let uniform = matches!(op, 0x981 | 0x986);
        let descriptor = uniform && word.bits(76, 1) != 0;
        let kind = word.bits(73, 3);
        let order = word.bits(77, 4);
        let variable = if uniform { 0x0c00_0000 } else { 0 }
            | 0x007f_ff00
            | if uniform && store { 0x3f } else { 0 };
        if kind > 6
            || word.bits(84, 3) > 5
            || !matches!(order, 0 | 4 | 5 | 7 | 10)
            || word.word(2) & !variable != 0
            || word.bits(81, 3) != if store { 0 } else { 7 }
            || (word.bits(76, 1) != 0 && !descriptor)
            || word.bits(91, 1) != u32::from(uniform)
            || word.word(3) & 0xc000_01ff != 0
        {
            return Err(self.native_mode(word));
        }
        let data = word.bits(if store { 32 } else { 16 }, 8) as u8;
        let words = if kind < 4 { 1 } else { 1 << (kind - 4) };
        let bytes = if kind < 2 {
            1
        } else if kind < 4 {
            2
        } else {
            4
        };
        if data != 255 && u32::from(data) + words > 255 {
            return Err(self.native_mode(word));
        }
        // STRONG.CTA makes this access coherent within the CTA. It does not
        // order earlier/later accesses to other locations or memory spaces.
        // Use scoped pointer operands when Vulkan can express that contract;
        // retain the existing fences for other modes and memory models.
        let cta_scope = (order == 5 && self.vulkan_memory_model && self.stage == Stage::Compute)
            .then(|| self.uconst(2));
        let scope = if order == 5 { 2 } else { 1 };
        let fence = matches!(order, 5 | 7 | 10) && cta_scope.is_none();
        if fence {
            self.native_fence(scope);
        }
        let access = if store { ACCESS_WRITE } else { ACCESS_READ };
        let site = self.native.as_ref().unwrap().site;
        let width = bytes * words;
        let align = if words > 1 { 4 } else { bytes };
        let mut precomputed_guest = None;
        let mut direct_done = None;
        if let Some(target) = self.ssbo_direct_target(site)
            && let Some((wave_fast, direct_phys, guest_opt)) =
                self.native_ssbo_direct_resolve(target, word, false, width, align, access, |g| {
                    g.native_global_address(word, store)
                })?
        {
            precomputed_guest = guest_opt;
            let fast = self.module.id();
            let cold = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(wave_fast, fast, cold);
            self.module.label_id(fast);
            if words > 1 {
                self.native_global_vector(direct_phys, data, words, store, cta_scope);
            } else {
                let n = self.native.as_ref().unwrap();
                let (value_ty, pointer_ty) = match bytes {
                    1 => (n.uint8, n.ptr8),
                    2 => (n.uint16, n.ptr16),
                    _ => (self.uint_ty, n.ptr32),
                };
                if store {
                    let pointer = spv_result!(self.module, OpConvertUToPtr, pointer_ty, integer_value: IdRef::from(direct_phys));
                    let value = if data == 255 {
                        self.zero
                    } else {
                        self.reg(data)
                    };
                    let value = if bytes < 4 {
                        spv_result!(self.module, OpUConvert, value_ty, unsigned_value: IdRef::from(value))
                    } else {
                        value
                    };
                    self.native_global_store(pointer, value, bytes, cta_scope);
                } else {
                    let value = self.native_global_read(
                        value_ty,
                        pointer_ty,
                        direct_phys,
                        bytes,
                        cta_scope,
                    );
                    let value = if bytes < 4 {
                        spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(value))
                    } else {
                        value
                    };
                    let value = if kind == 1 || kind == 3 {
                        self.sign_extend(value, bytes as u8)
                    } else {
                        value
                    };
                    if data != 255 {
                        self.write(Dest::Reg(data), value, Guard::always());
                    }
                }
            }
            self.module.branch(done);
            self.module.label_id(cold);
            direct_done = Some(done);
        }
        let address = match precomputed_guest {
            Some(guest) => guest,
            None => self.native_global_address(word, store)?,
        };
        // Naturally aligned 8B (`guest & 7 == 0`) / 16B (`guest & 15 == 0`)
        // accesses—and any 4B-aligned in-page vector—can never cross a 4 KiB
        // or 16 MiB page boundary, so ONE page-table walk with `bytes = 1`
        // completely decides the vector access with zero slow-loop walk duplication.
        if words > 1 && self.native.as_ref().unwrap().fault_capture.is_none() {
            let physical = self.native_page_table_resolve(address, 1, access);
            let zero64 = self.native_u64(0);
            let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero64);
            let addr_lo32 = spv_result!(
                self.module,
                OpUConvert,
                self.uint_ty,
                unsigned_value: IdRef::from(address)
            );
            let mask3 = self.uconst(3);
            let low2 = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, addr_lo32, mask3);
            let word_aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, low2, self.zero);
            let mask4k = self.uconst(0xFFF);
            let off4k = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, addr_lo32, mask4k);
            let limit4k = self.uconst(0x1000 - width);
            let single_page =
                spv_binary!(self.module, OpULessThanEqual, self.bool_ty, off4k, limit4k);
            let ok_addr = spv_binary!(
                self.module,
                OpLogicalAnd,
                self.bool_ty,
                word_aligned,
                single_page
            );
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, ok_addr);
            let fast = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            if self.native_fault_reporting() {
                let fault = self.module.id();
                self.module.branch_cond(valid, fast, fault);
                self.module.label_id(fast);
                self.native_global_vector(physical, data, words, store, cta_scope);
                self.module.branch(done);
                self.module.label_id(fault);
                self.native_fault(address, 4, access, site);
                self.module.branch(done);
            } else {
                self.module.branch_cond(valid, fast, done);
                self.module.label_id(fast);
                self.native_global_vector(physical, data, words, store, cta_scope);
                self.module.branch(done);
            }
            self.module.label_id(done);
            if let Some(done) = direct_done {
                self.module.branch(done);
                self.module.label_id(done);
            }
            if fence {
                self.native_fence(scope);
            }
            return Ok(());
        }
        let vector_done = if words > 1 {
            let physical = self.native_find_span(address, bytes * words, access, site, false);
            let zero = self.native_u64(0);
            let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero);
            let mask = self.native_u64(u64::from(bytes - 1));
            let ty = self.native.as_ref().unwrap().uint64;
            let alignment = spv_binary!(self.module, OpBitwiseAnd, ty, physical, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero);
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned);
            let fast = self.module.id();
            let slow = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(valid, fast, slow);
            self.module.label_id(fast);
            self.native_global_vector(physical, data, words, store, cta_scope);
            self.module.branch(done);
            self.module.label_id(slow);
            Some(done)
        } else {
            None
        };
        for component in 0..words {
            let bump = self.native_u64(u64::from(component * bytes));
            let guest = self.native_add(address, bump);
            // Aligned 1/2/4-byte scalar accesses can never cross a 4 KiB or
            // 16 MiB page boundary, and unaligned accesses are rejected by the
            // alignment check below; pass `bytes = 1` to skip redundant fits checks.
            let physical = self.native_page_table_resolve(guest, 1, access);
            let register = if data == 255 {
                255
            } else {
                data + component as u8
            };
            if self.native_outlined_global_component(
                guest, physical, register, kind, store, cta_scope, site,
            ) {
                continue;
            }
            let zero64 = self.native_u64(0);
            let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero64);
            let valid = if bytes == 1 {
                resident
            } else {
                let mask = self.native_u64(u64::from(bytes - 1));
                let ty = self.native.as_ref().unwrap().uint64;
                let alignment = spv_binary!(self.module, OpBitwiseAnd, ty, physical, mask);
                let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero64);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned)
            };
            // Missing and unaligned components report the same guest fault
            // before touching this component's destination or physical bytes.
            let body = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            if self.native_fault_reporting() {
                let fault = self.module.id();
                self.module.branch_cond(valid, body, fault);
                self.module.label_id(fault);
                self.native_fault(guest, bytes, access, site);
                self.module.branch(done);
            } else {
                self.module.branch_cond(valid, body, done);
            }
            self.module.label_id(body);
            let n = self.native.as_ref().unwrap();
            let (value_ty, pointer_ty) = match bytes {
                1 => (n.uint8, n.ptr8),
                2 => (n.uint16, n.ptr16),
                _ => (self.uint_ty, n.ptr32),
            };
            if store {
                let pointer = spv_result!(self.module, OpConvertUToPtr, pointer_ty, integer_value: IdRef::from(physical));
                let value = if data == 255 {
                    self.zero
                } else {
                    self.reg(data + component as u8)
                };
                let value = if bytes < 4 {
                    spv_result!(self.module, OpUConvert, value_ty, unsigned_value: IdRef::from(value))
                } else {
                    value
                };
                self.native_global_store(pointer, value, bytes, cta_scope);
            } else {
                let value =
                    self.native_global_read(value_ty, pointer_ty, physical, bytes, cta_scope);
                let value = if bytes < 4 {
                    spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(value))
                } else {
                    value
                };
                let value = if kind == 1 || kind == 3 {
                    self.sign_extend(value, bytes as u8)
                } else {
                    value
                };
                if data != 255 {
                    self.write(Dest::Reg(data + component as u8), value, Guard::always());
                }
            }
            self.module.branch(done);
            self.module.label_id(done);
        }
        if let Some(done) = vector_done {
            self.module.branch(done);
            self.module.label_id(done);
        }
        if let Some(done) = direct_done {
            self.module.branch(done);
            self.module.label_id(done);
        }
        if fence {
            self.native_fence(scope);
        }
        Ok(())
    }

    fn native_global_vector(
        &mut self,
        physical: u32,
        data: u8,
        words: u32,
        store: bool,
        cta_scope: Option<u32>,
    ) {
        let ty = self.module.type_vector(self.uint_ty, words);
        let pointer_ty = self
            .module
            .type_pointer(StorageClass::PhysicalStorageBuffer, ty);
        // Guest vector forms require scalar-word alignment, not vector alignment.
        if store {
            let pointer = spv_result!(self.module, OpConvertUToPtr, pointer_ty, integer_value: IdRef::from(physical));
            let values: Vec<_> = (0..words)
                .map(|component| {
                    if data == 255 {
                        self.zero
                    } else {
                        self.reg(data + component as u8)
                    }
                })
                .collect();
            let value = self.module.construct(ty, &values);
            self.native_global_store(pointer, value, 4, cta_scope);
        } else {
            let value = self.native_global_read(ty, pointer_ty, physical, 4, cta_scope);
            if data != 255 {
                for component in 0..words {
                    let word = self.module.extract(self.uint_ty, value, component);
                    self.write(Dest::Reg(data + component as u8), word, Guard::always());
                }
            }
        }
    }

    /// Global load that routes through `native_readonly_data` (`NonWritable`)
    /// when the shader never writes global memory and the access is unscoped,
    /// giving Mesa `ACCESS_NON_WRITEABLE | ACCESS_CAN_REORDER` (`SCOPE_CU`).
    pub(super) fn native_global_read(
        &mut self,
        ty: u32,
        pointer_ty: u32,
        address: u32,
        alignment: u32,
        cta_scope: Option<u32>,
    ) -> u32 {
        let has_writes = self.native.as_ref().is_some_and(|n| n.global_writes);
        if !has_writes && cta_scope.is_none() {
            return self.native_readonly_data(ty, address, alignment);
        }
        let pointer = spv_result!(
            self.module,
            OpConvertUToPtr,
            pointer_ty,
            integer_value: IdRef::from(address)
        );
        self.native_global_load(ty, pointer, alignment, cta_scope)
    }

    pub(super) fn native_global_load(
        &mut self,
        ty: u32,
        pointer: u32,
        alignment: u32,
        cta_scope: Option<u32>,
    ) -> u32 {
        let mut access = self.global_memory_access(alignment, cta_scope.is_some());
        access.set_make_pointer_visible(cta_scope.map(IdScope::from));
        self.module.load_memory(ty, pointer, Some(access))
    }

    pub(super) fn native_global_store(
        &mut self,
        pointer: u32,
        value: u32,
        alignment: u32,
        cta_scope: Option<u32>,
    ) {
        let mut access = self.global_memory_access(alignment, cta_scope.is_some());
        access.set_make_pointer_available(cta_scope.map(IdScope::from));
        self.module.store_memory(pointer, value, Some(access));
    }

    fn global_memory_access(&self, alignment: u32, scoped: bool) -> MemoryAccess {
        // Physical storage always requires Aligned. A non-private unscoped
        // access participates in explicit Vulkan memory-model barriers when
        // this shader can write global memory; read-only compute shaders omit
        // NonPrivatePointer to retain L0/L1 caching.
        let mut access = MemoryAccess::new();
        access.set_aligned(Some(LiteralInteger(alignment)));
        let has_writes = self.native.as_ref().is_some_and(|n| n.global_writes);
        access.set_non_private_pointer(scoped || (self.vulkan_memory_model && has_writes));
        access
    }
}
