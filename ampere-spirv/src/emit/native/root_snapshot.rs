//! Runtime-owned root metadata is immutable for one shader invocation.
use super::*;

#[derive(Default)]
pub(super) struct Snapshot {
    words32: BTreeMap<u32, u32>,
    words64: BTreeMap<u32, u32>,
}

impl Gen {
    pub(super) fn native_root_snapshot_open(&mut self) {
        // Reset before another entry function can reuse this emission state:
        // cached IDs must dominate their uses in the current function.
        self.native.as_mut().unwrap().root_snapshot = Snapshot::default();
        let mut snapshot = Snapshot::default();
        for word in [1, 2, 3, ROOT_FAULT_WORD + 2, ROOT_FAULT_WORD + 3] {
            let value = self.native_root32(word);
            snapshot.words32.insert(word, value);
        }
        for word in [ROOT_MEMORY_WORD, ROOT_IMAGES_WORD, ROOT_FAULT_WORD] {
            let value = self.native_root64(word);
            snapshot.words64.insert(word, value);
        }
        for bank in 0..CBUF_COUNT as u32 {
            let word = ROOT_CBUF_WORD + bank * 4;
            let physical = self.native_root64(word);
            let bytes = self.native_root32(word + 2);
            snapshot.words64.insert(word, physical);
            snapshot.words32.insert(word + 2, bytes);
            let flags = self.native_root32(word + 3);
            snapshot.words32.insert(word + 3, flags);
        }
        self.native.as_mut().unwrap().root_snapshot = snapshot;
    }

    pub(super) fn native_root32(&mut self, word: u32) -> u32 {
        if let Some(&value) = self
            .native
            .as_ref()
            .unwrap()
            .root_snapshot
            .words32
            .get(&word)
        {
            return value;
        }
        let offset = self.native_u64(u64::from(word) * 4);
        let address = self.native_add(self.native.as_ref().unwrap().root, offset);
        let raw = self.native_metadata32(address);
        self.native_specialize_root32(word, raw)
    }

    pub(super) fn native_root64(&mut self, word: u32) -> u32 {
        if let Some(&value) = self
            .native
            .as_ref()
            .unwrap()
            .root_snapshot
            .words64
            .get(&word)
        {
            return value;
        }
        let offset = self.native_u64(u64::from(word) * 4);
        let address = self.native_add(self.native.as_ref().unwrap().root, offset);
        self.native_metadata64(address)
    }

    pub(super) fn native_cbuf_descriptor(&mut self, bank: u32) -> (u32, u32) {
        let static_bank = (0..CBUF_COUNT as u32).find(|value| self.uints.get(value) == Some(&bank));
        if let Some(bank) = static_bank {
            let word = ROOT_CBUF_WORD + bank * 4;
            return (self.native_root64(word), self.native_root32(word + 2));
        }
        // Dynamic bank selection retains its executed lookup. Only private
        // descriptor metadata is cached; guest constant contents never are.
        let stride = self.uconst(16);
        let offset = self.module.with_id(132, self.uint_ty, &[bank, stride]);
        let header = self.uconst(ROOT_CBUF_WORD * 4);
        let offset = self.module.with_id(128, self.uint_ty, &[offset, header]);
        let offset = self.native_widen(offset);
        let entry = self.native_add(self.native.as_ref().unwrap().root, offset);
        let physical = self.native_metadata64(entry);
        let eight = self.native_u64(8);
        let size_at = self.native_add(entry, eight);
        (physical, self.native_metadata32(size_at))
    }
    /// Dynamic callers have already admitted the bank before this lookup.
    pub(super) fn native_cbuf_flags(&mut self, bank: u32) -> u32 {
        if let Some(bank) =
            (0..CBUF_COUNT as u32).find(|value| self.uints.get(value) == Some(&bank))
        {
            return self.native_root32(ROOT_CBUF_WORD + bank * 4 + 3);
        }
        let stride = self.uconst(16);
        let offset = self.module.with_id(132, self.uint_ty, &[bank, stride]);
        let header = self.uconst((ROOT_CBUF_WORD + 3) * 4);
        let offset = self.module.with_id(128, self.uint_ty, &[offset, header]);
        let offset = self.native_widen(offset);
        let address = self.native_add(self.native.as_ref().unwrap().root, offset);
        self.native_metadata32(address)
    }
}
