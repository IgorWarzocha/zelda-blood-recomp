//! One versioned catalogue supplies a read-only group to multiple materials.
use super::*;
use std::{collections::VecDeque, sync::Mutex};
mod charge;
mod footprint;

pub(in crate::graphics::guest_shaders) type Entries<V> = BTreeMap<u32, (V, u32)>;

pub(in crate::graphics::guest_shaders) struct CatalogueRows<V> {
    entries: Entries<V>,
    keys: Arc<[u32]>,
    packed: PackedRows,
    pub native: std::sync::OnceLock<Arc<nvn::SampledRows>>,
}

impl<V> CatalogueRows<V> {
    pub fn new(entries: Entries<V>) -> Self {
        Self {
            keys: entries.keys().copied().collect(),
            entries,
            packed: PackedRows::default(),
            native: Default::default(),
        }
    }

    fn packed(&self, binding: u32) -> Arc<[u8]> {
        self.packed.retain(binding, || {
            let mut bytes = Vec::with_capacity(self.entries.len() * 16);
            encode(self.entries.keys().copied(), binding, &mut bytes);
            bytes
        })
    }
}

#[derive(Default)]
struct PackedRows(Mutex<VecDeque<(u32, Arc<[u8]>)>>);

impl PackedRows {
    fn retain(&self, binding: u32, pack: impl FnOnce() -> Vec<u8>) -> Arc<[u8]> {
        let mut values = self.0.lock().unwrap();
        let entry = values
            .iter()
            .position(|(old, _)| *old == binding)
            .map(|i| values.remove(i).unwrap())
            .unwrap_or_else(|| (binding, pack().into()));
        let bytes = entry.1.clone();
        values.push_front(entry);
        values.truncate(4);
        bytes
    }
}

pub(in crate::graphics::guest_shaders) struct SamplerRows {
    pub entries: BTreeMap<u32, [u8; 44]>,
    pub modes: Vec<[u8; 3]>,
    packed: Option<PackedRows>,
    pub native: std::sync::OnceLock<Arc<[nvn::Sampler]>>,
}

impl SamplerRows {
    pub fn modes(id: u32, params: &[u8; 44]) -> Result<[u8; 3], BootFault> {
        let mode = [params[2], params[3], params[4]];
        if mode.iter().any(|&word| word > 7) {
            return Err(fault(format!(
                "invalid NVN sampler {id} wrap modes {mode:?}"
            )));
        }
        Ok(mode)
    }

    pub fn direct(entries: BTreeMap<u32, [u8; 44]>, modes: Vec<[u8; 3]>) -> Self {
        Self {
            entries,
            modes,
            packed: None,
            native: Default::default(),
        }
    }

    pub fn retained(entries: BTreeMap<u32, [u8; 44]>) -> Result<Self, BootFault> {
        let modes = entries
            .iter()
            .map(|(&id, params)| Self::modes(id, params))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            entries,
            modes,
            packed: Some(PackedRows::default()),
            native: Default::default(),
        })
    }

    pub(super) fn block(&self, binding: u32) -> super::directory_map::Block {
        use super::directory_map::Block;
        let encode = || {
            let mut words = Vec::with_capacity(self.entries.len() * 16);
            for (i, (&guest_handle, &modes)) in self.entries.keys().zip(&self.modes).enumerate() {
                let entry = n::ImageMapEntry {
                    guest_handle,
                    binding,
                    element: i as u32,
                    sampler_policy: n::SamplerBinding::encode_policy(modes),
                };
                words.extend(entry.words().into_iter().flat_map(u32::to_le_bytes));
            }
            words
        };
        match &self.packed {
            Some(packed) => Block::Wide(packed.retain(binding, encode)),
            None => Block::Inline(encode()),
        }
    }
}

pub(in crate::graphics::guest_shaders) enum Rows<V> {
    Direct(Entries<V>),
    Catalogue(Arc<CatalogueRows<V>>),
}

impl<V> std::ops::Deref for Rows<V> {
    type Target = Entries<V>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Direct(entries) => entries,
            Self::Catalogue(rows) => &rows.entries,
        }
    }
}

impl<V: Clone> Rows<V> {
    pub fn catalogue(&self) -> Option<&CatalogueRows<V>> {
        self.catalogue_owner().map(Arc::as_ref)
    }

    pub fn catalogue_owner(&self) -> Option<&Arc<CatalogueRows<V>>> {
        match self {
            Self::Catalogue(rows) => Some(rows),
            Self::Direct(_) => None,
        }
    }

    pub fn ordinal_keys(&self) -> Arc<[u32]> {
        match self {
            Self::Direct(entries) => entries.keys().copied().collect(),
            Self::Catalogue(rows) => rows.keys.clone(),
        }
    }

    pub fn narrow() -> Self {
        Self::Direct(BTreeMap::new())
    }

    pub fn insert(&mut self, id: u32, access: u32, view: &V) {
        if self.get(&id).is_some_and(|(_, old)| old & access == access) {
            return;
        }
        self.owned()
            .entry(id)
            .and_modify(|(_, old)| *old |= access)
            .or_insert_with(|| (view.clone(), access));
    }

    pub fn cover(&mut self, rows: &Arc<CatalogueRows<V>>, same: impl Fn(&V, &V) -> bool) -> bool {
        if let Self::Catalogue(current) = self
            && Arc::ptr_eq(current, rows)
        {
            return false;
        }
        if self.iter().all(|(id, (view, access))| {
            rows.entries
                .get(id)
                .is_some_and(|(candidate, wide)| *wide == *access && same(view, candidate))
        }) {
            *self = Self::Catalogue(rows.clone());
            return true;
        }
        // Preserve a mixed read/write group or a direct row outside the
        // catalogue. The former can arise even in a sampled image group.
        for (&id, (view, access)) in &rows.entries {
            self.insert(id, *access, view);
        }
        false
    }

    fn owned(&mut self) -> &mut Entries<V> {
        if let Self::Catalogue(rows) = self {
            *self = Self::Direct(rows.entries.clone());
        }
        let Self::Direct(entries) = self else {
            unreachable!()
        };
        entries
    }

    pub(super) fn block(&self, binding: u32) -> super::directory_map::Block {
        use super::directory_map::Block;
        match self {
            Self::Direct(entries) => {
                let mut bytes = Vec::with_capacity(entries.len() * 16);
                encode(entries.keys().copied(), binding, &mut bytes);
                Block::Inline(bytes)
            }
            Self::Catalogue(rows) => Block::Wide(rows.packed(binding)),
        }
    }
}

fn encode(ids: impl Iterator<Item = u32>, binding: u32, out: &mut Vec<u8>) {
    for (element, guest_handle) in ids.enumerate() {
        for word in [guest_handle, binding, element as u32, 0] {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
}
