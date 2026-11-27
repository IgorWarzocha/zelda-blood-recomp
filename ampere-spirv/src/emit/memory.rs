//! Byte-addressed memory, local storage and atomics.
use super::*;
use rspirv2::operand::{IdMemorySemantics, IdRef, IdScope};

impl Gen {
    pub(super) fn atom(
        &mut self,
        dest: u8,
        data: u8,
        addr: u8,
        offset: i32,
        one: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = if addr == 255 {
            self.zero
        } else {
            self.reg(addr)
        };
        let disp = self.uconst(offset as u32);
        let address = spv_binary!(self.module, OpIAdd, self.uint_ty, base, disp);
        let two = self.uconst(2);
        let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, address, two);
        let memory = self.memory;
        let element = self.sb_uint;
        let pointer = self
            .module
            .access_chain(element, memory, &[self.index0, index]);
        let value = if one {
            self.one
        } else if data == 255 {
            self.zero
        } else {
            self.reg(data)
        };
        let scope = self.uconst(1);
        let semantics = self.uconst(0x48);
        let old = spv_result!(self.module, OpAtomicIAdd, self.uint_ty, pointer: IdRef::from(pointer), memory: IdScope::from(scope), semantics: IdMemorySemantics::from(semantics), value: IdRef::from(value));
        if dest != 255 {
            self.write(Dest::Reg(dest), old, guard);
        }
        Ok(())
    }

    pub(super) fn memory(
        &mut self,
        store: bool,
        data: u8,
        addr: u8,
        offset: i32,
        bytes: u8,
        signed: bool,
        words: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = self.reg(addr);
        let disp = self.uconst(offset as u32);
        let address = spv_binary!(self.module, OpIAdd, self.uint_ty, base, disp);
        for word in 0..words {
            let bump = self.uconst(u32::from(word) * u32::from(bytes));
            let at = spv_binary!(self.module, OpIAdd, self.uint_ty, address, bump);
            let two = self.uconst(2);
            let index = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, at, two);
            let pointer =
                self.module
                    .access_chain(self.sb_uint, self.memory, &[self.index0, index]);
            if store {
                if guard.is_always() {
                    let stored = self.reg(data.wrapping_add(word));
                    self.module.store(pointer, stored);
                }
            } else {
                let loaded = self.module.load(self.uint_ty, pointer);
                let value = if bytes == 4 {
                    loaded
                } else {
                    let three = self.uconst(3);
                    let masked_addr =
                        spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, at, three);
                    let shift = spv_shift!(
                        self.module,
                        OpShiftLeftLogical,
                        self.uint_ty,
                        masked_addr,
                        three
                    );
                    let mask = self.uconst(if bytes == 1 { 0xff } else { 0xffff });
                    let shifted = spv_shift!(
                        self.module,
                        OpShiftRightLogical,
                        self.uint_ty,
                        loaded,
                        shift
                    );
                    let masked =
                        spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, shifted, mask);
                    if signed {
                        self.sign_extend(masked, bytes)
                    } else {
                        masked
                    }
                };
                self.write(Dest::Reg(data.wrapping_add(word)), value, guard);
            }
        }
        Ok(())
    }

    pub(super) fn sign_extend(&mut self, value: u32, bytes: u8) -> u32 {
        let shift = self.uconst(if bytes == 1 { 24 } else { 16 });
        let left = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, value, shift);
        let signed = self.bitcast(self.int_ty, left);
        let shifted = spv_shift!(
            self.module,
            OpShiftRightArithmetic,
            self.int_ty,
            signed,
            shift
        );
        self.bitcast(self.uint_ty, shifted)
    }

    pub(super) fn local_mem(
        &mut self,
        store: bool,
        data: u8,
        addr: u8,
        offset: u32,
        bytes: u8,
        signed: bool,
        words: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = if addr == 255 {
            self.zero
        } else {
            self.reg(addr)
        };
        let disp = self.uconst(offset);
        let sum = spv_binary!(self.module, OpIAdd, self.uint_ty, base, disp);
        let two = self.uconst(2);
        let word = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, sum, two);
        let space = self.local;
        let element = self.sb_uint;
        for lane in 0..words {
            let bump = self.uconst(u32::from(lane));
            let index = spv_binary!(self.module, OpIAdd, self.uint_ty, word, bump);
            let pointer = self
                .module
                .access_chain(element, space, &[self.index0, index]);
            if store {
                let stored = if data == 255 {
                    self.zero
                } else {
                    self.reg(data.wrapping_add(lane))
                };
                if guard.is_always() {
                    self.module.store(pointer, stored);
                }
            } else if data != 255 {
                let loaded = self.module.load(self.uint_ty, pointer);
                let value = if bytes == 4 || signed { loaded } else { loaded };
                self.write(Dest::Reg(data.wrapping_add(lane)), value, guard);
            }
        }
        Ok(())
    }
}
