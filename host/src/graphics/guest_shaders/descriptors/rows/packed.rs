//! Resource-free immutable lookup recipes survive byte-cache replacement.
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    hash::{BuildHasher, Hash},
    sync::{LazyLock, Mutex, Weak},
};

pub(in crate::graphics::guest_shaders) struct PackedRows {
    pub(super) keys: Arc<[u32]>,
    pub(super) policies: Option<Arc<[u32]>>,
    pub(super) values: Mutex<VecDeque<(u32, Arc<[u8]>)>>,
    pub(in crate::graphics::guest_shaders) arrays: nvn::SampledArrayOwner,
}

impl nvn::metadata::ScalarOwner for PackedRows {}

#[derive(Default)]
struct Intern {
    rows: HashMap<u64, Weak<PackedRows>>,
    order: VecDeque<u64>,
}

static HASH: LazyLock<std::collections::hash_map::RandomState> = LazyLock::new(Default::default);
static INTERN: LazyLock<Mutex<Intern>> = LazyLock::new(Default::default);

impl PackedRows {
    pub(super) fn images(keys: impl ExactSizeIterator<Item = u32> + Clone) -> Arc<Self> {
        Self::intern(keys, None::<std::iter::Empty<u32>>)
    }

    pub(super) fn samplers(
        keys: impl ExactSizeIterator<Item = u32> + Clone,
        modes: &[[u8; 3]],
    ) -> Arc<Self> {
        Self::intern(
            keys,
            Some(modes.iter().copied().map(n::SamplerBinding::encode_policy)),
        )
    }

    fn intern<K, P>(keys: K, policies: Option<P>) -> Arc<Self>
    where
        K: ExactSizeIterator<Item = u32> + Clone,
        P: ExactSizeIterator<Item = u32> + Clone,
    {
        let mut hash = HASH.build_hasher();
        keys.len().hash(&mut hash);
        for key in keys.clone() {
            key.hash(&mut hash);
        }
        policies.is_some().hash(&mut hash);
        if let Some(policies) = &policies {
            assert_eq!(keys.len(), policies.len());
            for policy in policies.clone() {
                policy.hash(&mut hash);
            }
        }
        let hash = std::hash::Hasher::finish(&hash);
        let mut index = INTERN.lock().unwrap();
        if let Some(rows) = index.rows.get(&hash).and_then(Weak::upgrade)
            && rows.keys.iter().copied().eq(keys.clone())
            && match (&rows.policies, &policies) {
                (None, None) => true,
                (Some(old), Some(new)) => old.iter().copied().eq(new.clone()),
                _ => false,
            }
        {
            return rows;
        }
        let rows = Arc::new(Self {
            keys: keys.collect(),
            policies: policies.map(Iterator::collect),
            values: Default::default(),
            arrays: Default::default(),
        });
        // A collision is only a miss: exact scalar equality above authorizes
        // reuse. Weak entries retain neither the recipe bytes nor resources.
        if !index.rows.contains_key(&hash) {
            while index.rows.len() >= 4096 {
                let oldest = index.order.pop_front().unwrap();
                index.rows.remove(&oldest);
            }
            index.order.push_back(hash);
        }
        index.rows.insert(hash, Arc::downgrade(&rows));
        rows
    }

    pub(in crate::graphics::guest_shaders::descriptors) fn len(&self) -> usize {
        self.keys.len() * 16
    }

    /// The resident layout qualifies binding once in its group header. Its
    /// original scalar rows are shared across bindings and physical image views.
    pub(in crate::graphics::guest_shaders::descriptors) fn resident_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.len());
        for (i, &guest_handle) in self.keys.iter().enumerate() {
            let entry = n::ImageMapEntry {
                guest_handle,
                binding: 0,
                element: i as u32,
                sampler_policy: self.policies.as_ref().map_or(0, |p| p[i]),
            };
            bytes.extend(entry.words().into_iter().flat_map(u32::to_le_bytes));
        }
        bytes
    }

    pub(in crate::graphics::guest_shaders::descriptors) fn bytes(&self, binding: u32) -> Arc<[u8]> {
        let mut values = self.values.lock().unwrap();
        let entry = values
            .iter()
            .position(|(old, _)| *old == binding)
            .map(|i| values.remove(i).unwrap())
            .unwrap_or_else(|| {
                let mut bytes = Vec::with_capacity(self.len());
                for (i, &guest_handle) in self.keys.iter().enumerate() {
                    let entry = n::ImageMapEntry {
                        guest_handle,
                        binding,
                        element: i as u32,
                        sampler_policy: self.policies.as_ref().map_or(0, |p| p[i]),
                    };
                    bytes.extend(entry.words().into_iter().flat_map(u32::to_le_bytes));
                }
                (binding, bytes.into())
            });
        let bytes = entry.1.clone();
        values.push_front(entry);
        values.truncate(4);
        bytes
    }
}
