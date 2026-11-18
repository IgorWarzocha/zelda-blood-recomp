//! Certify fixed scalar ranges from metadata, without moving guest loads.
use super::*;

#[derive(Default)]
pub(in crate::emit::native) struct StaticRanges {
    prologue: usize,
    banks: BTreeMap<u32, Range>,
}

struct Range {
    condition: u32,
    end: u32,
}

impl Gen {
    pub(in crate::emit::native) fn native_cbuf_ranges_open(&mut self) {
        self.native.as_mut().unwrap().constant_ranges = StaticRanges {
            prologue: self.module.code_position(),
            ..Default::default()
        };
    }

    pub(in crate::emit) fn native_cbuf_literal(&mut self, bank: u32, byte: u32, site: u32) -> u32 {
        let bank_id = self.uconst(bank);
        let byte_id = self.uconst(byte);
        let Some(end) = byte.checked_add(4).filter(|_| byte & 3 == 0) else {
            return self.native_cbuf(bank_id, byte_id, site);
        };
        let n = self.native.as_mut().unwrap();
        if bank >= CBUF_COUNT as u32 || n.fault_capture.is_some() {
            return self.native_cbuf(bank_id, byte_id, site);
        }
        let range = n
            .constant_ranges
            .banks
            .entry(bank)
            .or_insert_with(|| Range {
                condition: self.module.id(),
                end,
            });
        range.end = range.end.max(end);
        let condition = range.condition;

        let read = self.module.id();
        let checked = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(condition, read, checked);
        self.module.label_id(read);
        let (physical, _) = self.native_cbuf_descriptor(bank_id);
        let offset = self.native_u64(u64::from(byte));
        let at = self.native_add(physical, offset);
        let value = self.native_read32(at);
        self.module.branch(done);
        self.module.label_id(checked);
        let fallback = self
            .native_outlined_cbuf(bank_id, byte_id, site, 4)
            .expect("certified banks have an outlined scalar fallback");
        self.module.branch(done);
        self.module.label_id(done);
        self.module
            .with_id(245, self.uint_ty, &[value, read, fallback, checked])
    }

    pub(in crate::emit) fn native_cbuf_ranges_finish(&mut self) {
        let Some(n) = self.native.as_mut() else {
            return;
        };
        let StaticRanges { prologue, banks } = std::mem::take(&mut n.constant_ranges);
        if banks.is_empty() {
            return;
        }
        // The emitted access sites determine the exact maximum end, including
        // any lowered operands. Insert only nonfaulting SSA tests after the
        // immutable descriptor snapshots, where they dominate every use.
        let tail = self.module.code_position();
        let zero = self.native_u64(0);
        for (bank, range) in banks {
            let bank = self.uconst(bank);
            let (physical, size) = self.native_cbuf_descriptor(bank);
            let end = self.uconst(range.end);
            let present = self.module.with_id(171, self.bool_ty, &[physical, zero]);
            let covers = self.module.with_id(174, self.bool_ty, &[size, end]);
            self.module
                .code(167, &[self.bool_ty, range.condition, present, covers]);
        }
        self.module.move_code_tail(tail, prologue);
    }
}
