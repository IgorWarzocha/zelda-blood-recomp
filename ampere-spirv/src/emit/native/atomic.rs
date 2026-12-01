//! Guest atomics use a single native atomic or compare/exchange loop, never a
//! non-atomic host-style read/modify/write and never an unconditional ADD.
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::{Capability, StorageClass};
use rspirv2::operand::{IdMemorySemantics, IdRef, IdScope};

impl Gen {
    pub(super) fn native_surface_atomic(
        &mut self,
        word: Word,
        image: &images::Declaration,
        descriptor: u32,
    ) -> Result<(), Error> {
        let dim = word.bits(61, 3);
        let reduction = word.opcode() == 0x59f;
        let operation = word.bits(87, if reduction { 3 } else { 4 });
        if image.binding.kind != ImageKind::Storage
            || image.binding.multisampled
            || image.binding.component != Scalar::Uint
            || image.binding.format != 98
            || dim == 2
            || dim > 5
            || operation > 8
        {
            return Err(self.native_mode(word));
        }
        let dimensions = if dim >= 4 {
            3
        } else if dim == 3 {
            2
        } else {
            1
        };
        let coordinates: Vec<_> = (0..dimensions)
            .map(|i| {
                let value = self.reg((word.bits(24, 8) + i).min(255) as u8);
                self.bitcast(self.int_ty, value)
            })
            .collect();
        let coordinate = if dimensions == 1 {
            coordinates[0]
        } else {
            let ty = self.module.type_vector(self.int_ty, dimensions);
            self.module.construct(ty, &coordinates)
        };
        let pointer_type = self.module.type_pointer(StorageClass::Image, self.uint_ty);
        let pointer = spv_result!(self.module, OpImageTexelPointer, pointer_type, image: IdRef::from(descriptor), coordinate: IdRef::from(coordinate), sample: IdRef::from(self.zero));
        let scope = self.one; // Device
        let semantics = self.memory_semantics(0x808); // ImageMemory | AcquireRelease
        let value = self.reg(word.bits(32, 8) as u8);
        let result = match operation {
            0 => {
                spv_result!(self.module, OpAtomicIAdd, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            1 => {
                spv_result!(self.module, OpAtomicUMin, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            2 => {
                spv_result!(self.module, OpAtomicUMax, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            3 => {
                spv_result!(self.module, OpAtomicIIncrement, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics))
            }
            4 => {
                spv_result!(self.module, OpAtomicIDecrement, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics))
            }
            5 => {
                spv_result!(self.module, OpAtomicAnd, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            6 => {
                spv_result!(self.module, OpAtomicOr, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            7 => {
                spv_result!(self.module, OpAtomicXor, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            8 => {
                spv_result!(self.module, OpAtomicExchange, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
            }
            _ => unreachable!(),
        };
        let destination = word.bits(16, 8) as usize;
        if !reduction && destination < 255 {
            self.module.store(self.regs[destination], result);
        }
        Ok(())
    }

    pub(super) fn native_atomic(&mut self, word: Word) -> Result<(), Error> {
        let op = word.opcode();
        let shared = matches!(op, 0x38c | 0x38d | 0xf8c);
        let compare_exchange = matches!(op, 0x3a9 | 0x38d);
        let reduction = op == 0x98e;
        let increment = op == 0xf8c;
        let operation = if increment {
            0
        } else {
            word.bits(87, if reduction { 3 } else { 4 })
        };
        let kind = if increment { 0 } else { word.bits(73, 3) };
        let wide = matches!(kind, 2 | 5);
        let floating = kind == 3;
        if operation > 8
            || kind > 5
            || kind == 4
            || (shared && (wide || floating))
            || (compare_exchange && floating)
        {
            return Err(self.native_mode(word));
        }
        if wide {
            self.module.capability(Capability::Int64Atomics);
        } // Int64Atomics
        let n = self.native.as_ref().unwrap();
        let site = n.site;
        let bytes = if wide { 8 } else { 4 };
        let ty = if wide { n.uint64 } else { self.uint_ty };
        let uniform =
            op == 0x9a8 || (reduction && word.bits(24, 8) == 255 && word.bits(91, 1) != 0);
        let register = word.bits(24, 8);
        let mut low = if uniform {
            self.native_uniform(word.bits(64, 6))
        } else {
            self.reg(register as u8)
        };
        let extended = !shared && word.bits(72, 1) != 0;
        let offset = (word.word(1) as i32) >> 8;
        let guest = if shared {
            let stride = word.bits(78, 2);
            if stride != 0 {
                let amount = self.uconst(stride + 1);
                low = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, low, amount);
            }
            let offset = self.uconst(offset as u32);
            let address = spv_binary!(self.module, OpIAdd, self.uint_ty, low, offset);
            self.native_widen(address)
        } else if extended {
            let high = if uniform {
                self.native_uniform(word.bits(64, 6) + 1)
            } else if register != 255 {
                self.reg((register + 1) as u8)
            } else {
                self.zero
            };
            let base = self.native_pair(low, high);
            let offset = self.native_u64(offset as i64 as u64);
            self.native_add(base, offset)
        } else {
            let offset = self.uconst(offset as u32);
            let address = spv_binary!(self.module, OpIAdd, self.uint_ty, low, offset);
            self.native_widen(address)
        };
        let (pointer, valid) = if shared {
            let n = self.native.as_ref().unwrap();
            if n.shared == 0 {
                return Err(self.native_mode(word));
            }
            let (space, pointer, size) = (n.shared, n.shared_pointer, n.shared_bytes);
            let at = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(guest));
            let mask = self.uconst(3);
            let alignment = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, at, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, self.zero);
            let bounded = if size >= 4 {
                let limit = self.uconst(size - 4);
                spv_binary!(self.module, OpULessThanEqual, self.bool_ty, at, limit)
            } else {
                self.false_id
            };
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, aligned, bounded);
            let shift = self.uconst(2);
            let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, at, shift);
            // Out-of-range pointers are never dereferenced, but selecting a
            // legal index also avoids creating an invalid logical pointer.
            let index = self.module.select(self.uint_ty, valid, index, self.zero);
            (self.module.access_chain(pointer, space, &[index]), valid)
        } else {
            let physical = self.native_resolve(guest, bytes, ACCESS_READ | ACCESS_WRITE, site);
            let zero = self.native_u64(0);
            let resident = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero);
            let mask = self.native_u64(u64::from(bytes - 1));
            let uint64 = self.native.as_ref().unwrap().uint64;
            let alignment = spv_binary!(self.module, OpBitwiseAnd, uint64, physical, mask);
            let aligned = spv_binary!(self.module, OpIEqual, self.bool_ty, alignment, zero);
            let valid = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, resident, aligned);
            let pointer = if wide {
                self.native.as_ref().unwrap().ptr64
            } else {
                self.native.as_ref().unwrap().ptr32
            };
            (
                spv_result!(self.module, OpConvertUToPtr, pointer, integer_value: IdRef::from(physical)),
                valid,
            )
        };
        let body = self.module.id();
        let fault = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, fault);
        self.module.label_id(fault);
        self.native_fault(
            guest,
            bytes,
            ACCESS_READ | ACCESS_WRITE | if shared { ACCESS_SHARED } else { 0 },
            site,
        );
        self.module.branch(done);
        self.module.label_id(body);
        let workgroup = matches!(
            self.stage,
            Stage::Compute | Stage::Task | Stage::Mesh | Stage::TessControl
        );
        let scope = self.uconst(if shared || (word.bits(77, 4) == 5 && workgroup) {
            2
        } else {
            1
        });
        let semantics = self.memory_semantics(if shared { 0x108 } else { 0x48 });
        let read_semantics = self.memory_semantics(if shared { 0x102 } else { 0x42 });
        let data = word.bits(32, 8) as u8;
        let value = if increment {
            self.one
        } else if wide {
            let low = self.reg(data);
            let high = self.reg(data.saturating_add(1));
            self.native_pair(low, high)
        } else {
            self.reg(data)
        };
        let result = if compare_exchange {
            let replacement = word.bits(64, 8) as u8;
            let replacement = if wide {
                let low = self.reg(replacement);
                let high = self.reg(replacement.saturating_add(1));
                self.native_pair(low, high)
            } else {
                self.reg(replacement)
            };
            spv_result!(self.module, OpAtomicCompareExchange, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), equal: IdMemorySemantics::from(semantics), unequal: IdMemorySemantics::from(read_semantics), value: IdRef::from(replacement), comparator: IdRef::from(value))
        } else if matches!(operation, 3 | 4) || floating {
            self.native_atomic_loop(
                pointer,
                ty,
                scope,
                semantics,
                read_semantics,
                value,
                operation,
                floating,
                wide,
            )?
        } else {
            let signed = matches!(kind, 1 | 5);
            match operation {
                0 => {
                    spv_result!(self.module, OpAtomicIAdd, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                1 if signed => {
                    spv_result!(self.module, OpAtomicSMin, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                1 => {
                    spv_result!(self.module, OpAtomicUMin, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                2 if signed => {
                    spv_result!(self.module, OpAtomicSMax, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                2 => {
                    spv_result!(self.module, OpAtomicUMax, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                5 => {
                    spv_result!(self.module, OpAtomicAnd, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                6 => {
                    spv_result!(self.module, OpAtomicOr, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                7 => {
                    spv_result!(self.module, OpAtomicXor, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                8 => {
                    spv_result!(self.module, OpAtomicExchange, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value))
                }
                _ => unreachable!(),
            }
        };
        let destination = word.bits(16, 8) as u8;
        if !reduction && destination != 255 {
            if wide {
                let low = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(result));
                let shift = self.native_u64(32);
                let high = spv_shift!(self.module, OpShiftRightLogical, ty, result, shift);
                let high = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(high));
                self.module.store(self.regs[destination as usize], low);
                if destination < 254 {
                    self.module.store(self.regs[destination as usize + 1], high);
                }
            } else {
                self.module.store(self.regs[destination as usize], result);
            }
        }
        self.module.branch(done);
        self.module.label_id(done);
        Ok(())
    }

    fn native_atomic_loop(
        &mut self,
        pointer: u32,
        ty: u32,
        scope: u32,
        semantics: u32,
        read_semantics: u32,
        value: u32,
        operation: u32,
        floating: bool,
        wide: bool,
    ) -> Result<u32, Error> {
        let seen = if wide {
            self.native.as_ref().unwrap().cas_seen64
        } else {
            self.native.as_ref().unwrap().cas_seen
        };
        let initial = spv_result!(self.module, OpAtomicLoad, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(read_semantics));
        self.module.store(seen, initial);
        let head = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let old = self.module.load(ty, seen);
        let zero = if wide { self.native_u64(0) } else { self.zero };
        let one = if wide { self.native_u64(1) } else { self.one };
        let replacement = if floating {
            let flush = !self.uses_declared_flush();
            let old = if flush {
                self.native_flush_float(old)
            } else {
                old
            };
            let value = if flush {
                self.native_flush_float(value)
            } else {
                value
            };
            let old = self.bitcast(self.float_ty, old);
            let value = self.bitcast(self.float_ty, value);
            let value = match operation {
                0 => spv_binary!(self.module, OpFAdd, self.float_ty, old, value),
                1 => self.module.ext(self.float_ty, self.glsl, 37, &[old, value]),
                2 => self.module.ext(self.float_ty, self.glsl, 40, &[old, value]),
                _ => return Err(Error::Code),
            };
            let value = self.bitcast(self.uint_ty, value);
            if flush {
                self.native_flush_float(value)
            } else {
                value
            }
        } else if operation == 3 {
            let limit = spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, old, value);
            let plus = spv_binary!(self.module, OpIAdd, ty, old, one);
            self.module.select(ty, limit, zero, plus)
        } else {
            let is_zero = spv_binary!(self.module, OpIEqual, self.bool_ty, old, zero);
            let above = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, old, value);
            let reset = spv_binary!(self.module, OpLogicalOr, self.bool_ty, is_zero, above);
            let minus = spv_binary!(self.module, OpISub, ty, old, one);
            self.module.select(ty, reset, value, minus)
        };
        let observed = spv_result!(self.module, OpAtomicCompareExchange, ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), equal: IdMemorySemantics::from(semantics), unequal: IdMemorySemantics::from(read_semantics), value: IdRef::from(replacement), comparator: IdRef::from(old));
        let success = spv_binary!(self.module, OpIEqual, self.bool_ty, observed, old);
        self.module.store(seen, observed);
        self.module.loop_merge(done, next);
        self.module.branch_cond(success, done, next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
        Ok(old)
    }

    pub(in crate::emit) fn native_flush_float(&mut self, bits: u32) -> u32 {
        let exponent_mask = self.uconst(0x7f800000);
        let exponent = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, exponent_mask);
        let denormal = spv_binary!(self.module, OpIEqual, self.bool_ty, exponent, self.zero);
        let sign_mask = self.uconst(0x80000000);
        let signed_zero = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, sign_mask);
        self.module
            .select(self.uint_ty, denormal, signed_zero, bits)
    }
}
