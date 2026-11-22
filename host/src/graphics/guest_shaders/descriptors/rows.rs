//! One versioned catalogue supplies a read-only group to multiple materials.
use super::*;
mod charge;
mod footprint;
mod packed;
mod pages;
pub(in crate::graphics::guest_shaders) use packed::PackedRows;
pub(in crate::graphics::guest_shaders) use pages::{RowPage, Segments};

pub(in crate::graphics::guest_shaders) type Entries<V> = BTreeMap<u32, (V, u32)>;

pub(in crate::graphics::guest_shaders) struct CatalogueRows<V> {
    pub(in crate::graphics::guest_shaders) entries: Segments<V>,
    keys: Arc<[u32]>,
    packed: Arc<PackedRows>,
    pub native: std::sync::OnceLock<Arc<nvn::SampledRows>>,
    pub complete: std::sync::OnceLock<Arc<nvn::SampledArray>>,
    pub native_publication: Arc<std::sync::OnceLock<std::sync::Weak<nvn::SampledRows>>>,
    pub admitted_inputs: std::sync::OnceLock<()>,
    pub native_build: std::sync::Mutex<()>,
}

impl<V> CatalogueRows<V> {
    pub fn new(pages: Vec<Arc<RowPage<V>>>) -> Self {
        let entries = Segments::new(pages);
        let packed = PackedRows::images(entries.keys().copied());
        Self {
            keys: packed.keys.clone(),
            entries,
            packed,
            native: Default::default(),
            complete: Default::default(),
            native_publication: Default::default(),
            admitted_inputs: Default::default(),
            native_build: Default::default(),
        }
    }

    pub(in crate::graphics::guest_shaders) fn values(
        &self,
    ) -> impl ExactSizeIterator<Item = &(V, u32)> {
        self.entries.values()
    }

    pub(in crate::graphics::guest_shaders) fn publish_native(
        &self,
        make: impl FnOnce() -> Arc<nvn::SampledRows>,
    ) -> Arc<nvn::SampledRows> {
        let native = self.native.get_or_init(make);
        // The index receives only a weak publication. Pending native materials
        // may keep this product alive after the host catalogue has retired.
        let _ = self.native_publication.set(Arc::downgrade(native));
        native.clone()
    }

    fn packed(&self, binding: u32) -> super::directory_map::Block {
        super::directory_map::Block::Wide {
            rows: self.packed.clone(),
            binding,
        }
    }

    pub(in crate::graphics::guest_shaders) fn packed_owner(&self) -> &Arc<PackedRows> {
        &self.packed
    }
}

pub(in crate::graphics::guest_shaders) struct SamplerRows {
    pub entries: BTreeMap<u32, [u8; 44]>,
    pub modes: Vec<[u8; 3]>,
    packed: Option<Arc<PackedRows>>,
    pub native: std::sync::OnceLock<nvn::SamplerArray>,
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
        let packed = PackedRows::samplers(entries.keys().copied(), &modes);
        Ok(Self {
            entries,
            modes,
            packed: Some(packed),
            native: Default::default(),
        })
    }

    pub(in crate::graphics::guest_shaders) fn packed_owner(&self) -> Option<&Arc<PackedRows>> {
        self.packed.as_ref()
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
            Some(packed) => Block::Wide {
                rows: packed.clone(),
                binding,
            },
            None => Block::Inline(encode()),
        }
    }
}

pub(in crate::graphics::guest_shaders) enum Rows<V> {
    Direct(Entries<V>),
    Catalogue(Arc<CatalogueRows<V>>),
}

impl<V> Rows<V> {
    pub fn len(&self) -> usize {
        match self {
            Self::Direct(rows) => rows.len(),
            Self::Catalogue(rows) => rows.entries.len(),
        }
    }
    pub fn get(&self, key: &u32) -> Option<&(V, u32)> {
        match self {
            Self::Direct(rows) => rows.get(key),
            Self::Catalogue(rows) => rows.entries.get(key),
        }
    }
    pub fn iter(&self) -> pages::Iter<'_, V> {
        match self {
            Self::Direct(rows) => pages::Iter::direct(rows),
            Self::Catalogue(rows) => rows.entries.iter(),
        }
    }
    pub fn values(&self) -> impl ExactSizeIterator<Item = &(V, u32)> {
        self.iter().map(|(_, value)| value)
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
        for (&id, (view, access)) in rows.entries.iter() {
            self.insert(id, *access, view);
        }
        false
    }

    fn owned(&mut self) -> &mut Entries<V> {
        if let Self::Catalogue(rows) = self {
            *self = Self::Direct(
                rows.entries
                    .iter()
                    .map(|(&id, value)| (id, value.clone()))
                    .collect(),
            );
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
            Self::Catalogue(rows) => rows.packed(binding),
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
