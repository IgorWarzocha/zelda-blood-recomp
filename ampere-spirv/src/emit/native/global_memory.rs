//! Guest global addresses, admitted vector accesses and exact scalar fallbacks.
use super::*;
use crate::instruction::Word;

impl Gen {
    fn native_global_add_pair(&mut self, a: [u32; 2], b: [u32; 2]) -> [u32; 2] {
        let sum = self.module.with_id(149, self.pair_ty, &[a[0], b[0]]);
        let low = self.module.with_id(81, self.uint_ty, &[sum, 0]);
        let carry = self.module.with_id(81, self.uint_ty, &[sum, 1]);
        let high = self.module.with_id(128, self.uint_ty, &[a[1], b[1]]);
        let high = self.module.with_id(128, self.uint_ty, &[high, carry]);
        [low, high]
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
            // Keep the guest's low-word carry explicit across both additions;
            // only the completed address crosses into the native 64-bit ABI.
            let address = if ur == 63 {
                [low, high]
            } else {
                self.native_global_add_pair([low, high], [ur_low, ur_high])
            };
            let offset_low = self.uconst(offset as u32);
            let offset_high = self.uconst((offset >> 31) as u32);
            let [low, high] = self.native_global_add_pair(address, [offset_low, offset_high]);
            let pair = self.module.with_id(80, self.vec2u, &[low, high]);
            let ty = self.native.as_ref().unwrap().uint64;
            Ok(self.bitcast(ty, pair))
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
        let vector_done = if words > 1 {
            let physical = self.native_find_span(address, bytes * words, access, site, false);
            let zero = self.native_u64(0);
            let resident = self.module.with_id(171, self.bool_ty, &[physical, zero]);
            let mask = self.native_u64(u64::from(bytes - 1));
            let ty = self.native.as_ref().unwrap().uint64;
            let alignment = self.module.with_id(199, ty, &[physical, mask]);
            let aligned = self.module.with_id(170, self.bool_ty, &[alignment, zero]);
            let valid = self.module.with_id(167, self.bool_ty, &[resident, aligned]);
            let fast = self.module.id();
            let slow = self.module.id();
            let done = self.module.id();
            self.module.selection_merge(done);
            self.module.branch_cond(valid, fast, slow);
            self.module.label_id(fast);
            self.native_global_vector(physical, data, words, store);
            self.module.branch(done);
            self.module.label_id(slow);
            Some(done)
        } else {
            None
        };
        // Cross-span or unaligned vectors retain exact per-component admission,
        // faults and partial results; never widen the admitted allocation.
        for component in 0..words {
            let bump = self.native_u64(u64::from(component * bytes));
            let guest = self.native_add(address, bump);
            let physical = self.native_resolve(guest, bytes, access, site);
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
        if let Some(done) = vector_done {
            self.module.branch(done);
            self.module.label_id(done);
        }
        if matches!(order, 5 | 7 | 10) {
            self.native_fence(scope);
        }
        Ok(())
    }

    fn native_global_vector(&mut self, physical: u32, data: u8, words: u32, store: bool) {
        let ty = self.module.type_vector(self.uint_ty, words);
        let pointer_ty = self.module.type_pointer(5349, ty);
        let pointer = self.module.with_id(120, pointer_ty, &[physical]);
        // Guest vector forms require scalar-word alignment, not vector alignment.
        if store {
            let values: Vec<_> = (0..words)
                .map(|component| {
                    if data == 255 {
                        self.zero
                    } else {
                        self.reg(data + component as u8)
                    }
                })
                .collect();
            let value = self.module.with_id(80, ty, &values);
            self.module.store_aligned(pointer, value, 4);
        } else {
            let value = self.module.load_aligned(ty, pointer, 4);
            if data != 255 {
                for component in 0..words {
                    let word = self.module.with_id(81, self.uint_ty, &[value, component]);
                    self.write(Dest::Reg(data + component as u8), word, Guard::always());
                }
            }
        }
    }
}
