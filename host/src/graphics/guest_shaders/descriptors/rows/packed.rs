//! Resource-free immutable lookup recipes survive byte-cache replacement.
use super::*;
use platform::fast_hash::{FastHashMap, FastHasher};
use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    sync::{LazyLock, Mutex, Weak},
};

pub(in crate::graphics::guest_shaders) struct PackedRows {
    pub(in crate::graphics::guest_shaders::descriptors) hash: u64,
    pub(in crate::graphics::guest_shaders::descriptors) keys: Arc<[u32]>,
    pub(in crate::graphics::guest_shaders::descriptors) policies: Option<Arc<[u32]>>,
    pub(super) values: Mutex<VecDeque<(u32, Arc<[u8]>)>>,
    pub(in crate::graphics::guest_shaders) arrays: nvn::SampledArrayOwner,
}

impl nvn::metadata::ScalarOwner for PackedRows {}

#[derive(Default)]
struct Intern {
    rows: FastHashMap<u64, Weak<PackedRows>>,
    order: VecDeque<u64>,
}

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
        let mut hash = FastHasher::default();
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
        let hash = hash.finish();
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
            hash,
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

    pub(in crate::graphics::guest_shaders::descriptors) fn same_content(
        &self,
        keys: &Arc<[u32]>,
        policies: Option<&Arc<[u32]>>,
    ) -> bool {
        (Arc::ptr_eq(&self.keys, keys) || self.keys.as_ref() == keys.as_ref())
            && match (&self.policies, policies) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.as_ref() == b.as_ref(),
                _ => false,
            }
    }

    /// Compute `(base_handle, table_len)` for O(1) direct-indexed GPU lookup.
    /// Returns `Some((0, 0))` for empty / sentinel-only (`[u32::MAX]`) groups,
    /// and `None` if keys are unsorted, mix `u32::MAX`, or exceed `max_entries`.
    pub(in crate::graphics::guest_shaders::descriptors) fn direct_table_range(
        &self,
        max_entries: u64,
    ) -> Option<(u32, u32)> {
        if self.keys.is_empty() || self.keys.as_ref() == [u32::MAX] {
            return Some((0, 0));
        }
        let min = self.keys[0];
        let max = *self.keys.last()?;
        if max == u32::MAX || self.keys.windows(2).any(|w| w[0] >= w[1]) {
            return None;
        }
        let span = u64::from(max) - u64::from(min) + 1;
        if span > max_entries {
            return None;
        }
        Some((min, span as u32))
    }

    /// Direct-indexed lookup table bytes shared across bindings and views:
    /// 4-byte `element` entries for images, 8-byte `[element, policy]` for samplers.
    /// Absent slots are `u32::MAX` (`0xff` bytes).
    pub(in crate::graphics::guest_shaders::descriptors) fn direct_table_bytes(
        &self,
        base: u32,
        len: u32,
    ) -> Vec<u8> {
        let len = len as usize;
        if let Some(policies) = &self.policies {
            let mut bytes = vec![0xffu8; len * 8];
            for (i, (&guest_handle, &policy)) in self.keys.iter().zip(policies.iter()).enumerate() {
                let at = (guest_handle - base) as usize * 8;
                bytes[at..at + 4].copy_from_slice(&(i as u32).to_le_bytes());
                bytes[at + 4..at + 8].copy_from_slice(&policy.to_le_bytes());
            }
            bytes
        } else {
            let mut bytes = vec![0xffu8; len * 4];
            for (i, &guest_handle) in self.keys.iter().enumerate() {
                let at = (guest_handle - base) as usize * 4;
                bytes[at..at + 4].copy_from_slice(&(i as u32).to_le_bytes());
            }
            bytes
        }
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
