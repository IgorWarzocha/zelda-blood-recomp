//! Bounded entry-hoisted singleton image lookup and exact `DirectGroup` tables.
use super::*;
use rspirv2::operand::IdRef;

const MAX_GROUPS: usize = 8;

#[derive(Clone, Copy)]
pub(super) struct DirectGroup {
    pub(super) base: u32,
    pub(super) len: u32,
    pub(super) address: u32,
    pub(super) sampler: bool,
}

#[derive(Clone)]
pub(super) struct DirectDirectory {
    pub(super) groups: BTreeMap<u32, DirectGroup>,
}

#[derive(Default)]
pub(in crate::emit::native) struct Cache {
    planned: Vec<lookup::Range>,
    entries: BTreeMap<u32, (u32, u32)>,
    runtime_headers: Vec<(u32, lookup::Header)>,
    pub(super) direct: Option<DirectDirectory>,
}

impl Cache {
    pub(in crate::emit::native) fn plan(
        guest: &Guest,
        images: &[Declaration],
        samplers: &[Sampler],
    ) -> Self {
        let mut runtime_headers: Vec<(u32, lookup::Header)> = images
            .iter()
            .filter_map(|image| Some((image.binding.binding, image.lookup.header?)))
            .chain(
                samplers
                    .iter()
                    .filter_map(|sampler| Some((sampler.binding.binding, sampler.lookup.header?))),
            )
            .collect();
        runtime_headers.sort_by_key(|&(_, header)| header.index);
        let sampled = guest
            .words
            .iter()
            .filter(|word| {
                matches!(
                    word.opcode(),
                    0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
                )
            })
            .count();
        let mut groups: Vec<_> = images
            .iter()
            .filter(|image| image.lookup.header.is_none())
            .map(|image| (image.binding.instructions.len(), image.lookup))
            .chain(
                samplers
                    .iter()
                    .filter(|sampler| sampler.lookup.header.is_none())
                    .map(|sampler| (sampled, sampler.lookup)),
            )
            .filter(|&(uses, range)| uses > 1 && range.singleton())
            .collect();
        groups.sort_by_key(|&(uses, range)| (std::cmp::Reverse(uses), range.binding));
        Self {
            planned: groups
                .into_iter()
                .take(MAX_GROUPS)
                .map(|(_, range)| range)
                .collect(),
            entries: BTreeMap::new(),
            runtime_headers,
            direct: None,
        }
    }
}

impl Gen {
    pub(in crate::emit) fn native_image_cache_open(&mut self) {
        self.native.as_mut().unwrap().image_cache.direct = None;
        self.native.as_mut().unwrap().image_cache.entries.clear();
        let runtime_headers = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .runtime_headers
            .clone();
        let exact: Vec<_> = runtime_headers
            .into_iter()
            .filter(|(_, header)| !matches!(header.count, lookup::Count::Runtime { .. }))
            .collect();
        if !exact.is_empty() {
            self.native_direct_directory_open(&exact);
        }
        let planned = self.native.as_ref().unwrap().image_cache.planned.clone();
        for range in planned {
            self.native_image_singleton_open(range);
        }
    }

    fn native_direct_directory_open(&mut self, runtime_headers: &[(u32, lookup::Header)]) {
        let directory = self.native_root64(ROOT_IMAGES_WORD);
        let total = self.native_root32(2);
        let groups_count = runtime_headers[0].1.groups;
        let expected_total = self.uconst(groups_count + 1);
        let zero64 = self.native_u64(0);
        let present = spv_binary!(self.module, OpINotEqual, self.bool_ty, directory, zero64);
        let same_total = spv_binary!(self.module, OpIEqual, self.bool_ty, total, expected_total);
        let has_dir = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, present, same_total);

        let check_prefix = self.module.id();
        let no_prefix = self.module.id();
        let done_check = self.module.id();
        self.module.selection_merge(done_check);
        self.module.branch_cond(has_dir, check_prefix, no_prefix);

        self.module.label_id(check_prefix);
        let at_word = |this: &mut Self, base, byte| {
            let offset = this.native_u64(byte);
            let addr = this.native_add(base, offset);
            this.native_metadata32(addr)
        };
        let tag = self.native_metadata32(directory);
        let marker = at_word(self, directory, 4);
        let version = at_word(self, directory, 8);
        let actual_groups = at_word(self, directory, 12);
        let magic = self.uconst(crate::interface::ImageMapSlice::MAGIC);
        let expected_version = self.uconst(crate::interface::ImageMapSlice::VERSION);
        let expected_groups = self.uconst(groups_count);
        let ok_magic = spv_binary!(self.module, OpIEqual, self.bool_ty, tag, magic);
        let ok_marker = spv_binary!(self.module, OpIEqual, self.bool_ty, marker, self.zero);
        let ok_version = spv_binary!(
            self.module,
            OpIEqual,
            self.bool_ty,
            version,
            expected_version
        );
        let ok_groups = spv_binary!(
            self.module,
            OpIEqual,
            self.bool_ty,
            actual_groups,
            expected_groups
        );
        let ok0 = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, ok_magic, ok_marker);
        let ok1 = spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            ok_version,
            ok_groups
        );
        let prefix_ok = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, ok0, ok1);
        self.module.branch(done_check);

        self.module.label_id(no_prefix);
        self.module.branch(done_check);

        self.module.label_id(done_check);
        let is_direct = spv_result!(
            self.module,
            OpPhi,
            self.bool_ty,
            pair_id_ref_id_ref: [
                (IdRef::from(prefix_ok), IdRef::from(check_prefix)),
                (IdRef::from(self.false_id), IdRef::from(no_prefix)),
            ]
            .into_iter()
            .collect()
        );

        let load_headers = self.module.id();
        let skip_load = self.module.id();
        let done_load = self.module.id();
        self.module.selection_merge(done_load);
        self.module.branch_cond(is_direct, load_headers, skip_load);

        self.module.label_id(load_headers);
        let mut loaded = Vec::with_capacity(runtime_headers.len());
        for &(binding, header) in runtime_headers {
            let offset = self.native_u64(u64::from(header.index + 1) * 16);
            let record = self.native_add(directory, offset);
            let base = self.native_metadata32(record);
            let len = at_word(self, record, 4);
            let eight = self.native_u64(8);
            let addr_at = self.native_add(record, eight);
            let address = self.native_metadata64(addr_at);
            loaded.push((binding, header.sampler, base, len, address));
        }
        self.module.branch(done_load);

        self.module.label_id(skip_load);
        self.module.branch(done_load);

        self.module.label_id(done_load);
        let uint64 = self.native.as_ref().unwrap().uint64;
        let mut groups = BTreeMap::new();
        for (binding, sampler, base, len, address) in loaded {
            let base = spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(base), IdRef::from(load_headers)),
                    (IdRef::from(self.zero), IdRef::from(skip_load)),
                ]
                .into_iter()
                .collect()
            );
            let len = spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(len), IdRef::from(load_headers)),
                    (IdRef::from(self.zero), IdRef::from(skip_load)),
                ]
                .into_iter()
                .collect()
            );
            let address = spv_result!(
                self.module,
                OpPhi,
                uint64,
                pair_id_ref_id_ref: [
                    (IdRef::from(address), IdRef::from(load_headers)),
                    (IdRef::from(zero64), IdRef::from(skip_load)),
                ]
                .into_iter()
                .collect()
            );
            groups.insert(
                binding,
                DirectGroup {
                    base,
                    len,
                    address,
                    sampler,
                },
            );
        }
        self.native.as_mut().unwrap().image_cache.direct = Some(DirectDirectory { groups });
    }

    fn native_image_singleton_open(&mut self, range: lookup::Range) {
        let (directory, valid) = self.native_image_directory(range);
        let body = self.module.id();
        let absent = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(valid, body, absent);
        self.module.label_id(body);
        let offset = self.native_u64(u64::from(range.first) * 16);
        let address = self.native_add(directory, offset);
        let key = self.native_metadata32(address);
        let element = self.native_selected_image_row(address, Some(range.binding));
        self.module.branch(done);
        self.module.label_id(absent);
        self.module.branch(done);
        self.module.label_id(done);
        let missing = self.uconst(u32::MAX);
        let key = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(key), IdRef::from(body)), (IdRef::from(self.zero), IdRef::from(absent))].into_iter().collect());
        let element = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(element), IdRef::from(body)), (IdRef::from(missing), IdRef::from(absent))].into_iter().collect());
        self.native
            .as_mut()
            .unwrap()
            .image_cache
            .entries
            .insert(range.binding, (key, element));
    }

    pub(in crate::emit::native) fn native_image_element(
        &mut self,
        range: lookup::Range,
        handle: u32,
    ) -> u32 {
        if let Some(header) = range.header {
            return self.native_runtime_image_lookup(range.binding, header, handle);
        }
        if let Some(&(key, element)) = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .entries
            .get(&range.binding)
        {
            let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, handle, key);
            let missing = self.uconst(u32::MAX);
            self.module.select(self.uint_ty, equal, element, missing)
        } else {
            self.native_image_element_uncached(range, handle)
        }
    }
}
