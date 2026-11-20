//! Bounded invocation-local reuse of immutable typed handle resolution.
use super::*;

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
    },
}

#[derive(Default)]
pub(in crate::emit::native) struct Cache {
    planned: Vec<lookup::Range>,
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
            .map(|image| (image.binding.instructions.len(), image.lookup))
            .chain(samplers.iter().map(|sampler| (sampled, sampler.lookup)))
            .filter(|&(uses, _)| uses > 1)
            .collect();
        groups.sort_by_key(|&(uses, range)| (std::cmp::Reverse(uses), range.binding));
        Self {
            planned: groups
                .into_iter()
                .take(MAX_GROUPS)
                .map(|(_, r)| r)
                .collect(),
            entries: BTreeMap::new(),
        }
    }

    pub(in crate::emit::native) fn function_variables(&mut self, module: &mut Module, uint: u32) {
        self.entries.clear();
        let boolean = module.type_bool();
        let flag = module.type_pointer(7, boolean);
        let word = module.type_pointer(7, uint);
        for &range in &self.planned {
            if !range.singleton() {
                self.entries.insert(
                    range.binding,
                    Entry::Recent {
                        valid: module.fn_var(flag),
                        key: module.fn_var(word),
                        element: module.fn_var(word),
                    },
                );
            }
        }
    }
}

impl Gen {
    pub(in crate::emit) fn native_image_cache_open(&mut self) {
        let planned = self.native.as_ref().unwrap().image_cache.planned.clone();
        for range in planned {
            if range.singleton() {
                let runtime_policy = self
                    .native
                    .as_ref()
                    .unwrap()
                    .samplers
                    .iter()
                    .any(|sampler| {
                        sampler.lookup.binding == range.binding
                            && sampler.binding.uses_runtime_map_policy()
                    });
                self.native_image_singleton_open(range, runtime_policy);
            } else {
                let entry = self.native.as_ref().unwrap().image_cache.entries[&range.binding];
                let Entry::Recent {
                    valid,
                    key,
                    element,
                } = entry
                else {
                    unreachable!()
                };
                self.module.store(valid, self.false_id);
                self.module.store(key, self.zero);
                self.module.store(element, self.zero);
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
        let element = self.native_selected_image_element(address, range.binding);
        let policy = runtime_policy.then(|| {
            self.native_selected_image_word(address, range.binding, SAMPLER_POLICY_MAP_WORD)
        });
        self.module.branch(done);
        self.module.label_id(absent);
        self.module.branch(done);
        self.module.label_id(done);
        let missing = self.uconst(u32::MAX);
        let key = self
            .module
            .with_id(245, self.uint_ty, &[key, body, self.zero, absent]);
        let element = self
            .module
            .with_id(245, self.uint_ty, &[element, body, missing, absent]);
        let policy = policy.map(|policy| {
            self.module
                .with_id(245, self.uint_ty, &[policy, body, missing, absent])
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
    ) -> (u32, Option<u32>) {
        let entry = self
            .native
            .as_ref()
            .unwrap()
            .image_cache
            .entries
            .get(&range.binding);
        if let Some(&Entry::Singleton {
            key,
            element,
            policy: Some(policy),
        }) = entry
        {
            let matched = self.module.with_id(170, self.bool_ty, &[handle, key]);
            let missing = self.uconst(u32::MAX);
            let element = self
                .module
                .with_id(169, self.uint_ty, &[matched, element, missing]);
            let policy = self
                .module
                .with_id(169, self.uint_ty, &[matched, policy, missing]);
            (element, Some(policy))
        } else {
            (self.native_image_element(range, handle), None)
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
                let equal = self.module.with_id(170, self.bool_ty, &[handle, key]);
                let missing = self.uconst(u32::MAX);
                self.module
                    .with_id(169, self.uint_ty, &[equal, element, missing])
            }
            Some(Entry::Recent {
                valid,
                key,
                element,
            }) => {
                let valid_value = self.module.load(self.bool_ty, valid);
                let cached_key = self.module.load(self.uint_ty, key);
                let equal = self
                    .module
                    .with_id(170, self.bool_ty, &[handle, cached_key]);
                let hit = self
                    .module
                    .with_id(167, self.bool_ty, &[valid_value, equal]);
                let miss = self.module.id();
                let done = self.module.id();
                self.module.selection_merge(done);
                self.module.branch_cond(hit, done, miss);
                self.module.label_id(miss);
                let resolved = self.native_image_element_uncached(range, handle);
                self.module.store(key, handle);
                self.module.store(element, resolved);
                self.module.store(valid, self.true_id);
                self.module.branch(done);
                self.module.label_id(done);
                self.module.load(self.uint_ty, element)
            }
            None => self.native_image_element_uncached(range, handle),
        }
    }
}
