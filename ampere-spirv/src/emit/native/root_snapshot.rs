//! Runtime-owned root metadata is immutable for one shader invocation.
use super::*;

#[derive(Default)]
pub(super) struct Snapshot {
    words32: BTreeMap<u32, u32>,
    words64: BTreeMap<u32, u32>,
    banks: [Option<(u32, u32)>; CBUF_COUNT],
}

impl Gen {
    pub(super) fn native_root_snapshot_open(&mut self, used_banks: u32) {
        // Reset before another entry function can reuse this emission state:
        // cached IDs must dominate their uses in the current function.
        self.native.as_mut().unwrap().root_snapshot = Snapshot::default();
        let (global_access, has_images, fragment_alpha, alpha_test, fault_reporting) = {
            let n = self.native.as_ref().unwrap();
            (
                n.global_access,
                !n.images.is_empty() || !n.samplers.is_empty(),
                n.fragment_alpha,
                n.alpha_test,
                n.fault_reporting,
            )
        };
        let mut snapshot = Snapshot::default();
        if global_access {
            snapshot.words32.insert(1, self.native_root32(1));
            snapshot
                .words64
                .insert(ROOT_MEMORY_WORD, self.native_root64(ROOT_MEMORY_WORD));
        }
        if has_images {
            snapshot.words32.insert(2, self.native_root32(2));
            snapshot
                .words64
                .insert(ROOT_IMAGES_WORD, self.native_root64(ROOT_IMAGES_WORD));
            snapshot.words32.insert(
                ROOT_IMAGE_POOL_WORD,
                self.native_root32(ROOT_IMAGE_POOL_WORD),
            );
            snapshot.words32.insert(
                ROOT_IMAGE_POOL_COUNT_WORD,
                self.native_root32(ROOT_IMAGE_POOL_COUNT_WORD),
            );
            snapshot.words32.insert(
                ROOT_SAMPLER_POOL_WORD,
                self.native_root32(ROOT_SAMPLER_POOL_WORD),
            );
            snapshot.words32.insert(
                ROOT_SAMPLER_POOL_COUNT_WORD,
                self.native_root32(ROOT_SAMPLER_POOL_COUNT_WORD),
            );
            snapshot
                .words64
                .insert(ROOT_TIC_META_WORD, self.native_root64(ROOT_TIC_META_WORD));
            snapshot
                .words64
                .insert(ROOT_TSC_POLICY_WORD, self.native_root64(ROOT_TSC_POLICY_WORD));
        }
        if self.stage == Stage::Fragment && alpha_test {
            snapshot.words32.insert(3, self.native_root32(3));
            if fragment_alpha {
                snapshot
                    .words32
                    .insert(ROOT_FAULT_WORD + 2, self.native_root32(ROOT_FAULT_WORD + 2));
            }
        }
        if matches!(self.stage, Stage::Mesh | Stage::Task) {
            snapshot
                .words32
                .insert(ROOT_FAULT_WORD + 3, self.native_root32(ROOT_FAULT_WORD + 3));
        }
        if fault_reporting {
            snapshot
                .words64
                .insert(ROOT_FAULT_WORD, self.native_root64(ROOT_FAULT_WORD));
        }
        for bank in 0..CBUF_COUNT as u32 {
            if used_banks & (1 << bank) == 0 {
                continue;
            }
            let word = ROOT_CBUF_WORD + bank * 4;
            let physical = self.native_root64(word);
            let raw = self.native_root32(word + 2);
            let bytes = self.native_cbuf_effective_extent(physical, raw);
            snapshot.banks[bank as usize] = Some((physical, bytes));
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
        let static_bank = self
            .uint_literal(bank)
            .filter(|&bank| bank < CBUF_COUNT as u32);
        if let Some(bank) = static_bank {
            if let Some(snapshot) = self.native.as_ref().unwrap().root_snapshot.banks[bank as usize]
            {
                return snapshot;
            }
            let word = ROOT_CBUF_WORD + bank * 4;
            let physical = self.native_root64(word);
            let raw = self.native_root32(word + 2);
            return (physical, self.native_cbuf_effective_extent(physical, raw));
        }
        // Dynamic bank selection retains its executed lookup. Only private
        // descriptor metadata is cached; guest constant contents never are.
        let stride = self.uconst(16);
        let offset = spv_binary!(self.module, OpIMul, self.uint_ty, bank, stride);
        let header = self.uconst(ROOT_CBUF_WORD * 4);
        let offset = spv_binary!(self.module, OpIAdd, self.uint_ty, offset, header);
        let offset = self.native_widen(offset);
        let entry = self.native_add(self.native.as_ref().unwrap().root, offset);
        let physical = self.native_metadata64(entry);
        let eight = self.native_u64(8);
        let size_at = self.native_add(entry, eight);
        let raw = self.native_metadata32(size_at);
        (physical, self.native_cbuf_effective_extent(physical, raw))
    }

    fn native_cbuf_effective_extent(&mut self, physical: u32, bytes: u32) -> u32 {
        // Only present banks lend an extent, including compatibility-zero
        // eligibility. A malformed null address cannot authorize a read.
        let zero = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, physical, zero);
        self.module.select(self.uint_ty, present, bytes, self.zero)
    }
}

// The runtime keys exact immutable root shape, never guest buffer contents.
impl Gen {
    fn native_specialize_root32(&mut self, word: u32, raw: u32) -> u32 {
        if !STATE_SPECIALIZATION_WORDS.contains(&word) {
            return raw;
        }
        let enabled = self
            .module
            .spec_constant(self.uint_ty, 0, STATE_SPECIALIZATION_ENABLE);
        let value = self
            .module
            .spec_constant(self.uint_ty, 0, STATE_SPECIALIZATION_BASE + word);
        let enabled = spv_binary!(self.module, OpINotEqual, self.bool_ty, enabled, self.zero);
        self.module.select(self.uint_ty, enabled, value, raw)
    }
}
