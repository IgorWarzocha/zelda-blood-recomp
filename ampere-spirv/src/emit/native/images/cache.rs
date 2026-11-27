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

#[derive(Default)]
pub(in crate::emit::native) struct Cache {
    planned: Vec<(lookup::Range, bool)>,
    entries: BTreeMap<u32, Entry>,
}

impl Cache {
    pub(in crate::emit::native) fn plan(
        guest: &Guest,
        images: &[Declaration],
        samplers: &[Sampler],
    ) -> Self {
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
            .map(|image| (image.binding.instructions.len(), image.lookup, false))
            .chain(samplers.iter().map(|sampler| {
                (
                    sampled,
                    sampler.lookup,
                    sampler.binding.uses_runtime_map_policy(),
                )
            }))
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
