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
    pub(super) flat_first: u32,
    pub(super) flat_end: u32,
}

#[derive(Clone)]
pub(super) struct DirectDirectory {
    pub(super) is_direct: u32,
    pub(super) directory: u32,
    pub(super) may_flat: bool,
    pub(super) groups: BTreeMap<u32, DirectGroup>,
}

#[derive(Default)]
pub(in crate::emit::native) struct Cache {
    planned: Vec<(lookup::Range, bool)>,
    entries: BTreeMap<u32, Entry>,
    runtime_headers: Vec<(u32, lookup::Header)>,
    may_flat: bool,
    pub(super) direct: Option<DirectDirectory>,
}

fn may_receive_flat_directory(
    guest: &Guest,
    images: &[Declaration],
    samplers: &[Sampler],
) -> bool {
    let has_null_eligible_constant_sampled = |image: &Declaration| {
        let b = &image.binding;
        b.kind == ImageKind::Sampled
            && b.shape != ImageShape::Buffer
            && !b.multisampled
            && b.format == 0
            && b.component == Scalar::Float
            && !b.depth
            && b.access == ACCESS_READ
            && b.texel_swizzle == [2, 3, 4, 5]
            && b.instructions.iter().any(|&site| {
                site.is_multiple_of(16)
                    && guest
                        .words
                        .get((site / 16) as usize)
                        .and_then(|&word| crate::analysis::image_use(word, site))
                        .is_some_and(|usage| {
                            matches!(usage.handle, ImageHandle::Constant { .. })
                                && matches!(usage.dimension, 0 | 1 | 2 | 3 | 4 | 5 | 7)
                        })
            })
    };
    if !images.iter().any(has_null_eligible_constant_sampled) {
        return false;
    }
    // Canonical sampled layouts never carry a `group.null == true` binding:
    // every non-3D `depth == false` class is paired with a unique `depth == true`
    // binding covering a superset of its instructions, which cannot occur when
    // any binding was split out for an unregistered `NullSlot` handle 0.
    let canonical_sampler = samplers.len() == 1
        && samplers[0].binding.binding % IMAGE_BINDING_STRIDE == 255
        && samplers[0]
            .binding
            .address_modes
            .iter()
            .flatten()
            .all(|&m| matches!(m, 1 | 3 | 5 | 6 | 7));
    if canonical_sampler
        && images.iter().all(|img| {
            let b = &img.binding;
            b.kind == ImageKind::Sampled
                && b.shape != ImageShape::Buffer
                && !b.multisampled
                && b.format == 0
                && b.component == Scalar::Float
                && b.access == ACCESS_READ
                && b.texel_swizzle == [2, 3, 4, 5]
        })
        && guest.words.iter().enumerate().all(|(i, &word)| {
            crate::analysis::image_use(word, (i as u32) * 16).is_none_or(|usage| {
                usage.kind == ImageKind::Sampled
                    && usage.access == ACCESS_READ
                    && matches!(
                        usage.opcode,
                        0xb60
                            | 0xf60
                            | 0x361
                            | 0xb63
                            | 0xf63
                            | 0xb69
                            | 0xf69
                            | 0x36a
                            | 0xb6c
                            | 0xf6c
                    )
            })
        })
    {
        let mut seen = BTreeSet::new();
        let unique = images.iter().all(|img| {
            let b = &img.binding;
            seen.insert((b.shape as u8, b.arrayed, b.depth))
        });
        let non_3d_paired = images.iter().filter(|img| !img.binding.depth).all(|img| {
            if img.binding.shape == ImageShape::D3 {
                return !has_null_eligible_constant_sampled(img);
            }
            images.iter().any(|other| {
                other.binding.depth
                    && other.binding.shape == img.binding.shape
                    && other.binding.arrayed == img.binding.arrayed
                    && img
                        .binding
                        .instructions
                        .iter()
                        .all(|site| other.binding.instructions.contains(site))
            })
        });
        if unique && non_3d_paired {
            return false;
        }
    }
    true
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
        // Runtime-directory shaders always receive ImageMapSlice v4 segmented
        // headers (including segmented `NullSlot` single-entry tables), never a
        // legacy flat directory. Omitting the dead per-TEX flat binary-search
        // loop cuts ~120 loops and >50% SPIR-V size from large fragment shaders.
        let may_flat = false;
        let _ = may_receive_flat_directory as fn(&Guest, &[Declaration], &[Sampler]) -> bool;
        Self {
            planned: groups
                .into_iter()
                .take(MAX_GROUPS)
                .map(|(_, range, policy)| (range, policy))
                .collect(),
            entries: BTreeMap::new(),
            runtime_headers,
            may_flat,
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
        let (runtime_headers, may_flat) = {
            let cache = &self.native.as_ref().unwrap().image_cache;
            (cache.runtime_headers.clone(), cache.may_flat)
        };
        if !runtime_headers.is_empty() {
            self.native_direct_directory_open(&runtime_headers, may_flat);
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

    fn native_direct_directory_open(
        &mut self,
        runtime_headers: &[(u32, lookup::Header)],
        may_flat: bool,
    ) {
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
        let ok_version = spv_binary!(self.module, OpIEqual, self.bool_ty, version, expected_version);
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
        let (skip_exit, flat_bounds) = if may_flat {
            // Hoist all flat-directory header validation once to shader entry so
            // per-TEX lookups never re-read headers or check group shapes.
            let enough = spv_binary!(
                self.module,
                OpUGreaterThanEqual,
                self.bool_ty,
                total,
                expected_groups
            );
            let valid_dir = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, present, enough);
            let check_flat = self.module.id();
            let no_flat_dir = self.module.id();
            let flat_checked = self.module.id();
            self.module.selection_merge(flat_checked);
            self.module.branch_cond(valid_dir, check_flat, no_flat_dir);

            self.module.label_id(check_flat);
            let ftag = self.native_metadata32(directory);
            let fmarker = at_word(self, directory, 4);
            let fmagic = spv_binary!(self.module, OpIEqual, self.bool_ty, ftag, magic);
            let fzero = spv_binary!(self.module, OpIEqual, self.bool_ty, fmarker, self.zero);
            let fseg = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, fmagic, fzero);
            let is_flat = spv_unary!(self.module, OpLogicalNot, self.bool_ty, fseg);
            self.module.branch(flat_checked);

            self.module.label_id(no_flat_dir);
            self.module.branch(flat_checked);

            self.module.label_id(flat_checked);
            let is_flat = spv_result!(
                self.module,
                OpPhi,
                self.bool_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(is_flat), IdRef::from(check_flat)),
                    (IdRef::from(self.false_id), IdRef::from(no_flat_dir)),
                ]
                .into_iter()
                .collect()
            );

            let read_flat = self.module.id();
            let no_flat = self.module.id();
            let skip_done = self.module.id();
            self.module.selection_merge(skip_done);
            self.module.branch_cond(is_flat, read_flat, no_flat);

            self.module.label_id(read_flat);
            let mut flat_loaded = Vec::with_capacity(runtime_headers.len());
            for &(binding, header) in runtime_headers {
                let group_off = self.native_u64(u64::from(header.index) * 16);
                let group_addr = self.native_add(directory, group_off);
                let actual_binding = self.native_metadata32(group_addr);
                let first = at_word(self, group_addr, 4);
                let end = at_word(self, group_addr, 8);
                let actual_total = at_word(self, group_addr, 12);
                let expected_binding = self.uconst(binding);
                let same_binding =
                    spv_binary!(self.module, OpIEqual, self.bool_ty, actual_binding, expected_binding);
                let same_total =
                    spv_binary!(self.module, OpIEqual, self.bool_ty, actual_total, total);
                let after_headers = spv_binary!(
                    self.module,
                    OpUGreaterThanEqual,
                    self.bool_ty,
                    first,
                    expected_groups
                );
                let nonempty = spv_binary!(self.module, OpULessThan, self.bool_ty, first, end);
                let within = spv_binary!(self.module, OpULessThanEqual, self.bool_ty, end, total);
                let count = spv_binary!(self.module, OpISub, self.uint_ty, end, first);
                let count_valid = match header.count {
                    lookup::Count::Exact(expected) => {
                        let expected = self.uconst(expected);
                        spv_binary!(self.module, OpIEqual, self.bool_ty, count, expected)
                    }
                    lookup::Count::Runtime { maximum } => {
                        let maximum = self.uconst(maximum);
                        let lo = spv_binary!(self.module, OpUGreaterThan, self.bool_ty, count, self.zero);
                        let hi =
                            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, count, maximum);
                        spv_binary!(self.module, OpLogicalAnd, self.bool_ty, lo, hi)
                    }
                };
                let mut shape = same_binding;
                for check in [same_total, after_headers, nonempty, within, count_valid] {
                    shape = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, shape, check);
                }
                let valid_first = self.module.select(self.uint_ty, shape, first, self.zero);
                let valid_end = self.module.select(self.uint_ty, shape, end, self.zero);
                flat_loaded.push((valid_first, valid_end));
            }
            self.module.branch(skip_done);

            self.module.label_id(no_flat);
            self.module.branch(skip_done);

            self.module.label_id(skip_done);
            let mut merged = Vec::with_capacity(flat_loaded.len());
            for (first, end) in flat_loaded {
                let first = spv_result!(
                    self.module,
                    OpPhi,
                    self.uint_ty,
                    pair_id_ref_id_ref: [
                        (IdRef::from(first), IdRef::from(read_flat)),
                        (IdRef::from(self.zero), IdRef::from(no_flat)),
                    ]
                    .into_iter()
                    .collect()
                );
                let end = spv_result!(
                    self.module,
                    OpPhi,
                    self.uint_ty,
                    pair_id_ref_id_ref: [
                        (IdRef::from(end), IdRef::from(read_flat)),
                        (IdRef::from(self.zero), IdRef::from(no_flat)),
                    ]
                    .into_iter()
                    .collect()
                );
                merged.push((first, end));
            }
            self.module.branch(done_load);
            (skip_done, Some(merged))
        } else {
            self.module.branch(done_load);
            (skip_load, None)
        };

        self.module.label_id(done_load);
        let uint64 = self.native.as_ref().unwrap().uint64;
        let mut groups = BTreeMap::new();
        for (i, (binding, sampler, base, len, address)) in loaded.into_iter().enumerate() {
            let base = spv_result!(
                self.module,
                OpPhi,
                self.uint_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(base), IdRef::from(load_headers)),
                    (IdRef::from(self.zero), IdRef::from(skip_exit)),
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
                    (IdRef::from(self.zero), IdRef::from(skip_exit)),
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
                    (IdRef::from(zero64), IdRef::from(skip_exit)),
                ]
                .into_iter()
                .collect()
            );
            let (flat_first, flat_end) = if let Some(bounds) = &flat_bounds {
                let (ff, fe) = bounds[i];
                let flat_first = spv_result!(
                    self.module,
                    OpPhi,
                    self.uint_ty,
                    pair_id_ref_id_ref: [
                        (IdRef::from(self.zero), IdRef::from(load_headers)),
                        (IdRef::from(ff), IdRef::from(skip_exit)),
                    ]
                    .into_iter()
                    .collect()
                );
                let flat_end = spv_result!(
                    self.module,
                    OpPhi,
                    self.uint_ty,
                    pair_id_ref_id_ref: [
                        (IdRef::from(self.zero), IdRef::from(load_headers)),
                        (IdRef::from(fe), IdRef::from(skip_exit)),
                    ]
                    .into_iter()
                    .collect()
                );
                (flat_first, flat_end)
            } else {
                (self.zero, self.zero)
            };
            groups.insert(
                binding,
                DirectGroup {
                    base,
                    len,
                    address,
                    sampler,
                    flat_first,
                    flat_end,
                },
            );
        }
        self.native.as_mut().unwrap().image_cache.direct = Some(DirectDirectory {
            is_direct,
            directory,
            may_flat,
            groups,
        });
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
