//! Constant-bank reads and indexed load register writes.
use super::*;

impl Gen {
    pub(super) fn ldc(
        &mut self,
        dest: u8,
        addr: u8,
        bank: u32,
        offset: i32,
        words: u8,
        flat: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let base = self.reg(addr);
        let disp = self.uconst(offset as u32);
        let sum = self.module.with_id(128, self.uint_ty, &[base, disp]);
        if let Some(native) = &self.native {
            let site = native.site;
            let vector_done = if words > 1 {
                let (selected, byte) = self.native_cbuf_coordinates(sum, bank, flat);
                let (done, slow, values) =
                    self.native_cbuf_vector_begin(selected, byte, u32::from(words), flat);
                for (lane, value) in values.into_iter().enumerate() {
                    self.write(Dest::Reg(dest.wrapping_add(lane as u8)), value, guard);
                }
                self.module.branch(done);
                self.module.label_id(slow);
                Some(done)
            } else {
                None
            };
            for lane in 0..words {
                let bump = self.uconst(u32::from(lane) * 4);
                let at = self.module.with_id(128, self.uint_ty, &[sum, bump]);
                let (bank, byte) = if flat {
                    let shift = self.uconst(16);
                    let bank = self.module.with_id(194, self.uint_ty, &[at, shift]);
                    let mask = self.uconst(0xffff);
                    let byte = self.module.with_id(199, self.uint_ty, &[at, mask]);
                    (bank, byte)
                } else {
                    (self.uconst(bank), at)
                };
                let value = self.native_cbuf(bank, byte, site);
                self.write(Dest::Reg(dest.wrapping_add(lane)), value, guard);
            }
            if let Some(done) = vector_done {
                self.module.branch(done);
                self.module.label_id(done);
            }
            return Ok(());
        }
        let two = self.uconst(2);
        let word = self.module.with_id(194, self.uint_ty, &[sum, two]);
        for lane in 0..words {
            let index = if flat {
                let bump = self.uconst(u32::from(lane));
                self.module.with_id(128, self.uint_ty, &[word, bump])
            } else {
                let bank_base = self.uconst(bank * 16384 + u32::from(lane));
                self.module.with_id(128, self.uint_ty, &[bank_base, word])
            };
            let pointer = self
                .module
                .access_chain(self.sb_uint, self.cbuf, &[self.index0, index]);
            let value = self.module.load(self.uint_ty, pointer);
            self.write(Dest::Reg(dest.wrapping_add(lane)), value, guard);
        }
        Ok(())
    }

    pub(super) fn cbuf_word(&mut self, bank: u32, word: u32) -> Result<u32, Error> {
        if let Some(native) = &self.native {
            let site = native.site;
            if bank == 24 {
                return Ok(self.zero);
            }
            let bank = self.uconst(bank);
            let byte = self.uconst(word * 4);
            return Ok(self.native_cbuf(bank, byte, site));
        }
        let index = self.uconst(bank * 16384 + word);
        let pointer = self
            .module
            .access_chain(self.sb_uint, self.cbuf, &[self.index0, index]);
        Ok(self.module.load(self.uint_ty, pointer))
    }

    pub(super) fn cbuf_indexed(&mut self, bank: u32, word: u32, reg: u8) -> Result<u32, Error> {
        if let Some(native) = &self.native {
            let site = native.site;
            if bank == 24 {
                return Ok(self.zero);
            }
            let base = self.uconst(word * 4);
            let index = self.reg(reg);
            let byte = self.module.with_id(128, self.uint_ty, &[base, index]);
            let bank = self.uconst(bank);
            return Ok(self.native_cbuf(bank, byte, site));
        }
        let base = self.uconst(bank * 16384 + word);
        let index = self.reg(reg);
        let two = self.uconst(2);
        let shifted = self.module.with_id(194, self.uint_ty, &[index, two]);
        let sum = self.module.with_id(128, self.uint_ty, &[base, shifted]);
        let cbuf = self.cbuf;
        let element = self.sb_uint;
        let pointer = self.module.access_chain(element, cbuf, &[self.index0, sum]);
        Ok(self.module.load(self.uint_ty, pointer))
    }
}
