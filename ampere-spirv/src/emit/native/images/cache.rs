//! Bounded invocation-local reuse of complete immutable typed handle rows.
use super::*;
use rspirv2::core::operands::StorageClass;
use rspirv2::operand::IdRef;

const MAX_GROUPS: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum Entry {
    Singleton {
        key: u32,
        element: u32,
        policy: Option<u32>,
    },
    Recent {
        valid: u32,
        key: u32,
        element: u32,
        policy: Option<u32>,
    },
}

#[derive(Clone, Copy)]
pub(super) struct DirectGroup {
    pub(super) base: u32,
    pub(super) len: u32,
    pub(super) address: u32,
    pub(super) sampler: bool,
    pub(super) is_direct_mode: u32,
    pub(super) compact_count: u32,
}

#[derive(Clone)]
pub(super) struct DirectDirectory {
    pub(super) groups: BTreeMap<u32, DirectGroup>,
}

#[derive(Default)]
pub(in crate::emit::native) struct Cache {
    planned: Vec<(lookup::Range, bool)>,
    entries: BTreeMap<u32, Entry>,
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
        // Runtime-directory bindings use entry-hoisted O(1) direct tables with
        // pure SSA values; only legacy non-runtime bindings use Entry::Singleton/Recent.
        let mut groups: Vec<_> = images
            .iter()
            .filter(|image| image.lookup.header.is_none())
            .map(|image| (image.binding.instructions.len(), image.lookup, false))
            .chain(
                samplers
                    .iter()
                    .filter(|sampler| sampler.lookup.header.is_none())
                    .map(|sampler| {
                        (
                            sampled,
                            sampler.lookup,
                            sampler.binding.uses_runtime_map_policy(),
                        )
                    }),
            )
            .filter(|&(uses, _, _)| uses > 1)
            .collect();
        groups.sort_by_key(|&(uses, range, _)| (std::cmp::Reverse(uses), range.binding));
        Self {
            planned: groups
                .into_iter()
                .take(MAX_GROUPS)
                .map(|(_, range, policy)| (range, policy))
                .collect(),
            entries: BTreeMap::new(),
            runtime_headers,
            direct: None,
        }
    }

    pub(in crate::emit::native) fn function_variables(&mut self, module: &mut Module, uint: u32) {
        self.entries.clear();
        let boolean = module.type_bool();
        let flag = module.type_pointer(StorageClass::Function, boolean);
        let word = module.type_pointer(StorageClass::Function, uint);
        for &(range, policy) in &self.planned {
            if !range.singleton() {
                self.entries.insert(
                    range.binding,
                    Entry::Recent {
                        valid: module.fn_var(flag),
                        key: module.fn_var(word),
                        element: module.fn_var(word),
                        policy: policy.then(|| module.fn_var(word)),
                    },
                );
            }
        }
    }
}

impl Gen {
    pub(in crate::emit) fn native_image_cache_open(&mut self) {
        self.native.as_mut().unwrap().image_cache.direct = None;
        let runtime_headers = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .runtime_headers
            .clone();
        let mut exact = Vec::new();
        let mut indexed = Vec::new();
        for (binding, header) in runtime_headers {
            if matches!(header.count, lookup::Count::Runtime { .. }) {
                indexed.push((binding, header.sampler));
            } else {
                exact.push((binding, header));
            }
        }
        if !exact.is_empty() {
            self.native_direct_directory_open(&exact);
        } else if !indexed.is_empty() {
            self.native.as_mut().unwrap().image_cache.direct = Some(DirectDirectory {
                groups: BTreeMap::new(),
            });
        }
        if !indexed.is_empty() {
            let groups = &mut self
                .native
                .as_mut()
                .unwrap()
                .image_cache
                .direct
                .as_mut()
                .unwrap()
                .groups;
            for (binding, sampler) in indexed {
                groups.insert(
                    binding,
                    DirectGroup {
                        base: 0,
                        len: 0,
                        address: 0,
                        sampler,
                        is_direct_mode: 0,
                        compact_count: 0,
                    },
                );
            }
        }
        let planned = self.native.as_ref().unwrap().image_cache.planned.clone();
        for (range, runtime_policy) in planned {
            if range.singleton() {
                self.native_image_singleton_open(range, runtime_policy);
            } else {
                let entry = self.native.as_ref().unwrap().image_cache.entries[&range.binding];
                let Entry::Recent {
                    valid,
                    key,
                    element,
                    policy,
                } = entry
                else {
                    unreachable!()
                };
                self.module.store(valid, self.false_id);
                self.module.store(key, self.zero);
                self.module.store(element, self.zero);
                if let Some(policy) = policy {
                    self.module.store(policy, self.zero);
                }
            }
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
        let mut merged = Vec::with_capacity(loaded.len());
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
            merged.push((binding, sampler, base, len, address));
        }
        let mode_mask = self.uconst(crate::interface::ImageMapSlice::MODE_MASK);
        let len_mask = self.uconst(crate::interface::ImageMapSlice::LEN_MASK);
        let mut groups = BTreeMap::new();
        for (binding, sampler, base, len, address) in merged {
            let (is_direct_mode, compact_count) = if sampler {
                (self.true_id, self.zero)
            } else {
                let mode = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, len, mode_mask);
                let is_direct_mode =
                    spv_binary!(self.module, OpIEqual, self.bool_ty, mode, self.zero);
                let compact_count =
                    spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, len, len_mask);
                (is_direct_mode, compact_count)
            };
            groups.insert(
                binding,
                DirectGroup {
                    base,
                    len,
                    address,
                    sampler,
                    is_direct_mode,
                    compact_count,
                },
            );
        }
        self.native.as_mut().unwrap().image_cache.direct = Some(DirectDirectory { groups });
    }

    fn native_image_singleton_open(&mut self, range: lookup::Range, runtime_policy: bool) {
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
        let element = self.native_selected_image_row(address, Some(range.binding), runtime_policy);
        let policy = runtime_policy.then(|| {
            self.module.load(
                self.uint_ty,
                self.native.as_ref().unwrap().image_policy_result,
            )
        });
        self.module.branch(done);
        self.module.label_id(absent);
        self.module.branch(done);
        self.module.label_id(done);
        let missing = self.uconst(u32::MAX);
        let key = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(key), IdRef::from(body)), (IdRef::from(self.zero), IdRef::from(absent))].into_iter().collect());
        let element = spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(element), IdRef::from(body)), (IdRef::from(missing), IdRef::from(absent))].into_iter().collect());
        let policy = policy.map(|policy| {
            spv_result!(self.module, OpPhi, self.uint_ty, pair_id_ref_id_ref: [(IdRef::from(policy), IdRef::from(body)), (IdRef::from(missing), IdRef::from(absent))].into_iter().collect())
        });
        self.native.as_mut().unwrap().image_cache.entries.insert(
            range.binding,
            Entry::Singleton {
                key,
                element,
                policy,
            },
        );
    }

    pub(in crate::emit::native) fn native_sampler_row(
        &mut self,
        range: lookup::Range,
        handle: u32,
        runtime_policy: bool,
    ) -> (u32, Option<u32>) {
        if let Some(header) = range.header {
            return self.native_runtime_image_lookup(range.binding, header, handle, runtime_policy);
        }
        if !runtime_policy {
            return (self.native_image_element(range, handle), None);
        }
        let entry = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .entries
            .get(&range.binding)
            .copied();
        match entry {
            Some(Entry::Singleton {
                key,
                element,
                policy: Some(policy),
            }) => {
                let matched = spv_binary!(self.module, OpIEqual, self.bool_ty, handle, key);
                let missing = self.uconst(u32::MAX);
                let element = self.module.select(self.uint_ty, matched, element, missing);
                let policy = self.module.select(self.uint_ty, matched, policy, missing);
                (element, Some(policy))
            }
            Some(
                entry @ Entry::Recent {
                    policy: Some(_), ..
                },
            ) => self.native_image_recent(range, handle, entry),
            _ => {
                let (element, policy) = self.native_image_map_row(range, handle);
                (element, Some(policy))
            }
        }
    }

    pub(in crate::emit::native) fn native_image_element(
        &mut self,
        range: lookup::Range,
        handle: u32,
    ) -> u32 {
        if let Some(header) = range.header {
            return self
                .native_runtime_image_lookup(range.binding, header, handle, false)
                .0;
        }
        let entry = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .entries
            .get(&range.binding)
            .copied();
        match entry {
            Some(Entry::Singleton { key, element, .. }) => {
                let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, handle, key);
                let missing = self.uconst(u32::MAX);
                self.module.select(self.uint_ty, equal, element, missing)
            }
            Some(entry @ Entry::Recent { .. }) => self.native_image_recent(range, handle, entry).0,
            None => self.native_image_element_uncached(range, handle),
        }
    }

    fn native_image_recent(
        &mut self,
        range: lookup::Range,
        handle: u32,
        entry: Entry,
    ) -> (u32, Option<u32>) {
        let Entry::Recent {
            valid,
            key,
            element,
            policy,
        } = entry
        else {
            unreachable!()
        };
        let valid_value = self.module.load(self.bool_ty, valid);
        let cached_key = self.module.load(self.uint_ty, key);
        let equal = spv_binary!(self.module, OpIEqual, self.bool_ty, handle, cached_key);
        let hit = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, valid_value, equal);
        let miss = self.module.id();
        let done = self.module.id();
        self.module.selection_merge(done);
        self.module.branch_cond(hit, done, miss);
        self.module.label_id(miss);
        let resolved = self.native_image_map_element(range, handle, policy.is_some());
        self.module.store(key, handle);
        self.module.store(element, resolved);
        if let Some(policy) = policy {
            let resolved = self.module.load(
                self.uint_ty,
                self.native.as_ref().unwrap().image_policy_result,
            );
            self.module.store(policy, resolved);
        }
        self.module.store(valid, self.true_id);
        self.module.branch(done);
        self.module.label_id(done);
        // A hit lends the exact original row result. It never re-enters the
        // directory to rediscover the sampler policy of this same handle.
        let element = self.module.load(self.uint_ty, element);
        (
            element,
            policy.map(|policy| self.module.load(self.uint_ty, policy)),
        )
    }
}
