//! LDGSTS uses real bounded global loads and workgroup stores. Synchronous
//! instruction completion is a deliberate native implementation of the guest
//! copy groups, not omitted copies or invented scoreboard completion.
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(super) fn native_global_to_shared(&mut self, word: Word) -> Result<(), Error> {
        let promoted = word.word(2) & !0x0780003f == 0x08101d40;
        let descriptor = word.word(2) & !0x0380007f == 0x0c101c00
            && word.bits(64, 6) < 63
            && word.bits(64, 1) == 0;
        let n = self.native.as_ref().unwrap();
        let (shared, shared_pointer, shared_bytes, site, result) = (
            n.shared,
            n.shared_pointer,
            n.shared_bytes,
            n.site,
            n.cb_result,
        );
        let global = word.bits(24, 8) as u8;
        if (!promoted && !descriptor)
            || word.word(1) & 0xf000 != 0
            || shared == 0
            || global >= 254
            || global % 2 != 0
        {
            return Err(self.native_mode(word));
        }
        let address = self.reg(word.bits(16, 8) as u8);
        let offset = (word.bits(48, 16) as i16 as i32) << 4;
        let offset = self.uconst(offset as u32);
        let address = self.module.with_id(128, self.uint_ty, &[address, offset]);
        let low = self.reg(global);
        let high = self.reg(global + 1);
        let guest = self.native_pair(low, high);
        let offset = (word.bits(32, 12) as i32) << 20 >> 20;
        let offset = self.native_u64(offset as i64 as u64);
        let guest = self.native_add(guest, offset);
        let enable = self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(if promoted { 90 } else { 70 }, 1) != 0,
            uniform: false,
        });
        let bounded = if shared_bytes >= 16 {
            let limit = self.uconst(shared_bytes - 16);
            self.module.with_id(178, self.bool_ty, &[address, limit])
        } else {
            self.false_id
        };
        let mask = self.uconst(3);
        let alignment = self.module.with_id(199, self.uint_ty, &[address, mask]);
        let aligned = self
            .module
            .with_id(170, self.bool_ty, &[alignment, self.zero]);
        let valid = self.module.with_id(167, self.bool_ty, &[bounded, aligned]);
        let body = self.module.id();
        let fault = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, fault);
        self.module.label_id(fault);
        let failed = self.native_widen(address);
        self.native_fault(failed, 16, ACCESS_SHARED | ACCESS_WRITE, site);
        self.module.branch(done);
        self.module.label_id(body);
        for component in 0..4u32 {
            self.module.store(result, self.zero);
            let load = self.module.id();
            let loaded = self.module.id();
            self.module.selection_merge(loaded);
            self.module.branch_cond(enable, load, loaded);
            self.module.label_id(load);
            let offset = self.native_u64(u64::from(component * 4));
            let at = self.native_add(guest, offset);
            let physical = self.native_resolve(at, 4, ACCESS_READ, site);
            let zero = self.native_u64(0);
            let resident = self.module.with_id(171, self.bool_ty, &[physical, zero]);
            let mask = self.native_u64(3);
            let ty = self.native.as_ref().unwrap().uint64;
            let alignment = self.module.with_id(199, ty, &[physical, mask]);
            let aligned = self.module.with_id(170, self.bool_ty, &[alignment, zero]);
            let valid = self.module.with_id(167, self.bool_ty, &[resident, aligned]);
            let bad = self.module.with_id(168, self.bool_ty, &[aligned]);
            let bad = self.module.with_id(167, self.bool_ty, &[resident, bad]);
            let fault = self.module.id();
            let checked = self.module.id();
            self.module.selection_merge(checked);
            self.module.branch_cond(bad, fault, checked);
            self.module.label_id(fault);
            self.native_fault(at, 4, ACCESS_READ, site);
            self.module.branch(checked);
            self.module.label_id(checked);
            let read = self.module.id();
            let read_done = self.module.id();
            self.module.selection_merge(read_done);
            self.module.branch_cond(valid, read, read_done);
            self.module.label_id(read);
            let value = self.native_read32(physical);
            self.module.store(result, value);
            self.module.branch(read_done);
            self.module.label_id(read_done);
            self.module.branch(loaded);
            self.module.label_id(loaded);
            let shift = self.uconst(2);
            let index = self.module.with_id(194, self.uint_ty, &[address, shift]);
            let offset = self.uconst(component);
            let index = self.module.with_id(128, self.uint_ty, &[index, offset]);
            let pointer = self.module.access_chain(shared_pointer, shared, &[index]);
            let value = self.module.load(self.uint_ty, result);
            self.module.store(pointer, value);
        }
        self.module.branch(done);
        self.module.label_id(done);
        Ok(())
    }
}
