//! Native memory spaces and addressing, without flattening guest allocations.
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(super) fn native_constant_load(&mut self, word: Word) -> Result<(), Error> {
        let uniform = word.opcode() != 0xb82;
        let indexed = word.opcode() != 0xab9;
        let kind = word.bits(73, 3);
        let mode = if uniform { 0 } else { word.bits(78, 2) };
        if kind > 5 || !matches!(mode, 0 | 2) || (uniform && matches!(kind, 1 | 3)) {
            return Err(self.native_mode(word));
        }
        let destination = word.bits(16, 8);
        let components = if kind == 5 { 2 } else { 1 };
        let bytes = if kind < 2 {
            1
        } else if kind < 4 {
            2
        } else {
            4
        };
        if destination != if uniform { 63 } else { 255 }
            && destination + components > if uniform { 63 } else { 255 }
        {
            return Err(self.native_mode(word));
        }
        let base = if !indexed {
            self.zero
        } else if uniform {
            self.native_uniform(word.bits(24, 6))
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let offset = if indexed {
            word.bits(38, 16) as i16 as i32 as u32
        } else {
            word.bits(38, 16)
        };
        let offset = self.uconst(offset);
        let address = self.module.with_id(128, self.uint_ty, &[base, offset]);
        let site = self.native.as_ref().unwrap().site;
        let mut values = Vec::new();
        for component in 0..components {
            let bump = self.uconst(component * 4);
            let byte = self.module.with_id(128, self.uint_ty, &[address, bump]);
            let (bank, byte) = if mode == 2 {
                let shift = self.uconst(16);
                let bank = self.module.with_id(194, self.uint_ty, &[byte, shift]);
                let mask = self.uconst(65535);
                let byte = self.module.with_id(199, self.uint_ty, &[byte, mask]);
                (bank, byte)
            } else {
                (self.uconst(word.bits(54, 5)), byte)
            };
            let value = self.native_cbuf_typed(bank, byte, site, bytes);
            values.push(if matches!(kind, 1 | 3) {
                self.sign_extend(value, bytes as u8)
            } else {
                value
            });
        }
        for (component, value) in values.into_iter().enumerate() {
            self.write(
                if uniform {
                    Dest::Ur(destination as u8 + component as u8)
                } else {
                    Dest::Reg(destination as u8 + component as u8)
                },
                value,
                Guard::always(),
            );
        }
        Ok(())
    }

    pub(super) fn native_matrix_load(&mut self, word: Word) -> Result<(), Error> {
        let count_bits = word.bits(72, 2);
        if count_bits == 3 || word.predicate() != 7 || word.word(2) & !0x0800_4300 != 0 {
            return Err(self.native_mode(word));
        }
        let count = 1 << count_bits;
        let destination = word.bits(16, 8);
        if destination % count != 0 || destination + count > 255 {
            return Err(self.native_mode(word));
        }
        let mut base = self.reg(word.bits(24, 8) as u8);
        if word.bits(91, 1) != 0 {
            let uniform = self.native_uniform(word.bits(32, 6));
            base = self.module.with_id(128, self.uint_ty, &[base, uniform]);
        } else if word.bits(32, 8) != 0 {
            return Err(self.native_mode(word));
        }
        let lane = self.native_lane();
        let three = self.uconst(3);
        let two = self.uconst(2);
        let row = self.module.with_id(194, self.uint_ty, &[lane, two]);
        let column = self.module.with_id(199, self.uint_ty, &[lane, three]);
        let offset = self.uconst(word.bits(40, 24));
        let transposed = word.bits(78, 1) != 0;
        for matrix in 0..count {
            let value = if transposed {
                let first_row = self.module.with_id(196, self.uint_ty, &[column, self.one]);
                let column_byte = self.module.with_id(196, self.uint_ty, &[row, self.one]);
                let mut halves = Vec::new();
                for half in 0..2 {
                    let bump = self.uconst(matrix * 8 + half);
                    let source_lane = self.module.with_id(128, self.uint_ty, &[first_row, bump]);
                    let address = self.native_shuffle(base, source_lane);
                    let address = self
                        .module
                        .with_id(128, self.uint_ty, &[address, column_byte]);
                    let address = self.module.with_id(128, self.uint_ty, &[address, offset]);
                    halves.push(self.native_matrix_shared_read(address, 2)?);
                }
                let shift = self.uconst(16);
                let high = self.module.with_id(196, self.uint_ty, &[halves[1], shift]);
                self.module.with_id(197, self.uint_ty, &[halves[0], high])
            } else {
                let bump = self.uconst(matrix * 8);
                let source_lane = self.module.with_id(128, self.uint_ty, &[row, bump]);
                let address = self.native_shuffle(base, source_lane);
                let column_byte = self.module.with_id(196, self.uint_ty, &[column, two]);
                let address = self
                    .module
                    .with_id(128, self.uint_ty, &[address, column_byte]);
                let address = self.module.with_id(128, self.uint_ty, &[address, offset]);
                self.native_matrix_shared_read(address, 4)?
            };
            self.module
                .store(self.regs[(destination + matrix) as usize], value);
        }
        Ok(())
    }

    fn native_matrix_shared_read(&mut self, address: u32, bytes: u32) -> Result<u32, Error> {
        let n = self.native.as_ref().unwrap();
        let (space, pointer, size, result, site) = (
            n.shared,
            n.shared_pointer,
            n.shared_bytes,
            n.cb_result,
            n.site,
        );
        if space == 0 {
            return Err(Error::Code);
        }
        let mask = self.uconst(bytes - 1);
        let alignment = self.module.with_id(199, self.uint_ty, &[address, mask]);
        let aligned = self
            .module
            .with_id(170, self.bool_ty, &[alignment, self.zero]);
        let bounded = if size >= bytes {
            let limit = self.uconst(size - bytes);
            self.module.with_id(178, self.bool_ty, &[address, limit])
        } else {
            self.false_id
        };
        let valid = self.module.with_id(167, self.bool_ty, &[aligned, bounded]);
        let body = self.module.id();
        let fault = self.module.id();
        let done = self.module.id();
        self.module.store(result, self.zero);
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, fault);
        self.module.label_id(fault);
        let guest = self.native_widen(address);
        self.native_fault(guest, bytes, ACCESS_READ | ACCESS_SHARED, site);
        self.module.branch(done);
        self.module.label_id(body);
        let two = self.uconst(2);
        let index = self.module.with_id(194, self.uint_ty, &[address, two]);
        let pointer = self.module.access_chain(pointer, space, &[index]);
        let value = self.module.load(self.uint_ty, pointer);
        let value = if bytes == 2 {
            let mask = self.uconst(2);
            let lane = self.module.with_id(199, self.uint_ty, &[address, mask]);
            let three = self.uconst(3);
            let shift = self.module.with_id(196, self.uint_ty, &[lane, three]);
            let value = self.module.with_id(194, self.uint_ty, &[value, shift]);
            let mask = self.uconst(0xffff);
            self.module.with_id(199, self.uint_ty, &[value, mask])
        } else {
            value
        };
        self.module.store(result, value);
        self.module.branch(done);
        self.module.label_id(done);
        Ok(self.module.load(self.uint_ty, result))
    }

    pub(super) fn native_uniform(&mut self, register: u32) -> u32 {
        if register == 63 {
            self.zero
        } else {
            self.module.load(self.uint_ty, self.urs[register as usize])
        }
    }

    pub(super) fn native_barrier(&mut self, word: Word) -> Result<(), Error> {
        let op = word.opcode();
        if matches!(op, 0x91a | 0x9af) {
            if word.word(0) != 0x7000 | op
                || word.word(2) != 0
                || (op == 0x91a && word.word(1) & !0x7fff != 0x8000)
                || (op == 0x9af && word.word(1) != 0)
            {
                return Err(self.native_mode(word));
            }
            // Copies are actual shader loads/stores, complete in instruction
            // order. Group commit/wait preserves visibility, not a fake event.
            self.native_fence(2);
            return Ok(());
        }
        if op == 0xb1d {
            if word.word(1) != 0 || word.word(2) & !0x10000 != 0 || word.predicate() != 7 {
                return Err(self.native_mode(word));
            }
            let workgroup = self.uconst(2);
            let semantics = self.uconst(0x100 | 0x40 | 0x800 | 0x8);
            self.module.code(224, &[workgroup, workgroup, semantics]);
        } else {
            let scope = if op == 0x992 {
                let scope = word.bits(76, 3);
                if word.word(1) != 0
                    || word.word(2) != scope << 12
                    || !matches!(scope, 0 | 2 | 3 | 5)
                {
                    return Err(self.native_mode(word));
                }
                if scope == 0 { 2 } else { 1 }
            } else {
                1
            };
            self.native_fence(scope);
        }
        Ok(())
    }

    pub(in crate::emit) fn subgroup_shared_barrier(&mut self) {
        // Subgroup scope: other warps may not reach this load, so a workgroup
        // barrier would wait for invocations that never arrive.
        let scope = self.uconst(3);
        let semantics = self.uconst(0x108);
        self.module.code(224, &[scope, scope, semantics]);
    }

    fn native_fence(&mut self, scope: u32) {
        // Vertex/fragment invocations have no Vulkan workgroup. Widen a
        // native CTA fence to device scope rather than emit an illegal scope.
        let scope = if scope == 2
            && !matches!(
                self.stage,
                Stage::Compute | Stage::Task | Stage::Mesh | Stage::TessControl
            ) {
            1
        } else {
            scope
        };
        let scope = self.uconst(scope);
        let semantics = self.uconst(0x100 | 0x40 | 0x800 | 0x8);
        self.module.code(225, &[scope, semantics]);
    }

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
            let sum = self.module.with_id(128, self.uint_ty, &[low, ur_low]);
            let offset = self.uconst(offset as u32);
            let sum = self.module.with_id(128, self.uint_ty, &[sum, offset]);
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
        let address = self.native_global_address(word, store)?;
        let scope = if order == 5 { 2 } else { 1 };
        if matches!(order, 5 | 7 | 10) {
            self.native_fence(scope);
        }
        let access = if store { ACCESS_WRITE } else { ACCESS_READ };
        let site = self.native.as_ref().unwrap().site;
        // A vector normally lives in one admitted interval. Resolve that
        // interval once, but retain component-wise admission across real view
        // boundaries instead of manufacturing a larger contiguous allocation.
        let vector = if words > 1 {
            Some(self.native_find_span(address, bytes * words, access, site, false))
        } else {
            None
        };
        for component in 0..words {
            let bump = self.native_u64(u64::from(component * bytes));
            let guest = self.native_add(address, bump);
            let physical = if let Some(vector) = vector {
                let zero = self.native_u64(0);
                let resident = self.module.with_id(171, self.bool_ty, &[vector, zero]);
                let fast = self.module.id();
                let slow = self.module.id();
                let merged = self.module.id();
                let result = self.native.as_ref().unwrap().resolved;
                self.module.selection_merge(merged);
                self.module.branch_cond(resident, fast, slow);
                self.module.label_id(fast);
                let physical = self.native_add(vector, bump);
                self.module.store(result, physical);
                self.module.branch(merged);
                self.module.label_id(slow);
                let physical = self.native_resolve(guest, bytes, access, site);
                self.module.store(result, physical);
                self.module.branch(merged);
                self.module.label_id(merged);
                self.module
                    .load(self.native.as_ref().unwrap().uint64, result)
            } else {
                self.native_resolve(guest, bytes, access, site)
            };
            let zero64 = self.native_u64(0);
            let resident = self.module.with_id(171, self.bool_ty, &[physical, zero64]);
            let mask = self.native_u64(u64::from(bytes - 1));
            let ty = self.native.as_ref().unwrap().uint64;
            let alignment = self.module.with_id(199, ty, &[physical, mask]);
            let aligned = self.module.with_id(170, self.bool_ty, &[alignment, zero64]);
            let valid = self.module.with_id(167, self.bool_ty, &[resident, aligned]);
            let unaligned = self.module.with_id(168, self.bool_ty, &[aligned]);
            let unaligned = self
                .module
                .with_id(167, self.bool_ty, &[resident, unaligned]);
            let fault = self.module.id();
            let checked = self.module.id();
            self.module.selection_merge(checked);
            self.module.branch_cond(unaligned, fault, checked);
            self.module.label_id(fault);
            self.native_fault(guest, bytes, access, site);
            self.module.branch(checked);
            self.module.label_id(checked);
            let body = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(valid, body, done);
            self.module.label_id(body);
            let n = self.native.as_ref().unwrap();
            let (value_ty, pointer_ty) = match bytes {
                1 => (n.uint8, n.ptr8),
                2 => (n.uint16, n.ptr16),
                _ => (self.uint_ty, n.ptr32),
            };
            let pointer = self.module.with_id(120, pointer_ty, &[physical]);
            if store {
                let value = if data == 255 {
                    self.zero
                } else {
                    self.reg(data + component as u8)
                };
                let value = if bytes < 4 {
                    self.module.with_id(113, value_ty, &[value])
                } else {
                    value
                };
                self.module.store_aligned(pointer, value, bytes);
            } else {
                let value = self.module.load_aligned(value_ty, pointer, bytes);
                let value = if bytes < 4 {
                    self.module.with_id(113, self.uint_ty, &[value])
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
        if matches!(order, 5 | 7 | 10) {
            self.native_fence(scope);
        }
        Ok(())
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
        let mut base = self.reg(word.bits(24, 8) as u8);
        if shared && word.bits(78, 2) != 0 {
            let shift = self.uconst(word.bits(78, 2) + 1);
            base = self.module.with_id(196, self.uint_ty, &[base, shift]);
        }
        if word.bits(91, 1) != 0 {
            let uniform = word.bits(if store { 64 } else { 32 }, 6);
            let value = self.native_uniform(uniform);
            base = self.module.with_id(128, self.uint_ty, &[base, value]);
        }
        let offset = self.uconst(word.bits(40, 24));
        let address = self.module.with_id(128, self.uint_ty, &[base, offset]);
        let extent = bytes * components;
        let valid = if size >= extent {
            let limit = self.uconst(size - extent);
            self.module.with_id(178, self.bool_ty, &[address, limit])
        } else {
            self.false_id
        };
        let body = self.module.id();
        let fault = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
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
        self.module.label_id(body);
        for component in 0..components {
            let bump = self.uconst(component * bytes);
            let at = self.module.with_id(128, self.uint_ty, &[address, bump]);
            let two = self.uconst(2);
            let index = self.module.with_id(194, self.uint_ty, &[at, two]);
            let pointer = self.module.access_chain(pointer_ty, space, &[index]);
            if store {
                let value = if data == 255 {
                    self.zero
                } else {
                    self.reg(data + component as u8)
                };
                if bytes == 4 {
                    self.module.store(pointer, value);
                } else {
                    self.native_subword_store(pointer, at, value, bytes, shared);
                }
            } else if data != 255 {
                let mut value = if shared && bytes < 4 {
                    let scope = self.uconst(2);
                    let semantics = self.uconst(0);
                    self.module
                        .with_id(227, self.uint_ty, &[pointer, scope, semantics])
                } else {
                    self.module.load(self.uint_ty, pointer)
                };
                if bytes < 4 {
                    let three = self.uconst(3);
                    let lane = self.module.with_id(199, self.uint_ty, &[at, three]);
                    let shift = self.module.with_id(196, self.uint_ty, &[lane, three]);
                    value = self.module.with_id(194, self.uint_ty, &[value, shift]);
                    let mask = self.uconst(if bytes == 1 { 0xff } else { 0xffff });
                    value = self.module.with_id(199, self.uint_ty, &[value, mask]);
                    if kind == 1 || kind == 3 {
                        value = self.sign_extend(value, bytes as u8);
                    }
                }
                self.write(Dest::Reg(data + component as u8), value, Guard::always());
            }
        }
        self.module.branch(done);
        self.module.label_id(done);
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
        let lane = self.module.with_id(199, self.uint_ty, &[address, three]);
        let shift = self.module.with_id(196, self.uint_ty, &[lane, three]);
        let mask = self.uconst(if bytes == 1 { 0xff } else { 0xffff });
        let value = self.module.with_id(199, self.uint_ty, &[value, mask]);
        let bits = self.module.with_id(196, self.uint_ty, &[value, shift]);
        let mask = self.module.with_id(196, self.uint_ty, &[mask, shift]);
        let keep = self.module.with_id(200, self.uint_ty, &[mask]);
        if !shared {
            let old = self.module.load(self.uint_ty, pointer);
            let kept = self.module.with_id(199, self.uint_ty, &[old, keep]);
            let value = self.module.with_id(197, self.uint_ty, &[kept, bits]);
            self.module.store(pointer, value);
            return;
        }
        let scope = self.uconst(2);
        let semantics = self.uconst(0);
        let seen = self.native.as_ref().unwrap().cas_seen;
        let initial = self
            .module
            .with_id(227, self.uint_ty, &[pointer, scope, semantics]);
        self.store(seen, initial);
        let head = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let old = self.module.load(self.uint_ty, seen);
        let kept = self.module.with_id(199, self.uint_ty, &[old, keep]);
        let value = self.module.with_id(197, self.uint_ty, &[kept, bits]);
        let observed = self.module.with_id(
            230,
            self.uint_ty,
            &[pointer, scope, semantics, semantics, value, old],
        );
        self.store(seen, observed);
        let success = self.module.with_id(170, self.bool_ty, &[observed, old]);
        self.module.loop_merge(done, next);
        self.module.branch_cond(success, done, next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
    }
}
