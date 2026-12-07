//! A catalogue generation supplies read-only, ordered sampled alternatives.
use super::*;

#[derive(Clone)]
pub enum SampledRow {
    Ready(TextureView),
    Captured(Arc<dyn SampledImage>),
}

impl SampledRow {
    pub fn view(&self, device: &mut Device) -> Result<TextureView, Error> {
        match self {
            Self::Ready(view) => Ok(view.clone()),
            Self::Captured(image) => image.ready_view().map_or_else(|| image.realize(device), Ok),
        }
    }

    fn deferred(&self) -> bool {
        matches!(self, Self::Captured(_))
    }
}

#[derive(Clone)]
pub(crate) enum SurfaceSlice {
    Dense(Arc<[Surface]>),
    Excluding {
        surfaces: Arc<[Surface]>,
        excluded: Arc<[usize]>,
    },
}

impl From<Arc<[Surface]>> for SurfaceSlice {
    fn from(surfaces: Arc<[Surface]>) -> Self {
        Self::Dense(surfaces)
    }
}

impl SurfaceSlice {
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Dense(surfaces) => surfaces.is_empty(),
            Self::Excluding { surfaces, excluded } => surfaces.len() <= excluded.len(),
        }
    }

    pub(crate) fn dedup_key(&self) -> (usize, usize) {
        match self {
            Self::Dense(surfaces) => (Arc::as_ptr(surfaces) as *const Surface as usize, 0),
            Self::Excluding { surfaces, excluded } => (
                Arc::as_ptr(surfaces) as *const Surface as usize,
                Arc::as_ptr(excluded) as *const usize as usize,
            ),
        }
    }

    pub(crate) fn iter(&self) -> SurfaceSliceIter<'_> {
        match self {
            Self::Dense(surfaces) => SurfaceSliceIter {
                surfaces,
                excluded: &[],
                index: 0,
                ex_index: 0,
            },
            Self::Excluding { surfaces, excluded } => SurfaceSliceIter {
                surfaces,
                excluded,
                index: 0,
                ex_index: 0,
            },
        }
    }
}

pub(crate) struct SurfaceSliceIter<'a> {
    surfaces: &'a [Surface],
    excluded: &'a [usize],
    index: usize,
    ex_index: usize,
}

impl<'a> Iterator for SurfaceSliceIter<'a> {
    type Item = &'a Surface;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(&skip) = self.excluded.get(self.ex_index) {
            if self.index == skip {
                self.index += 1;
                self.ex_index += 1;
            } else {
                break;
            }
        }
        let surface = self.surfaces.get(self.index)?;
        self.index += 1;
        Some(surface)
    }
}

enum Rows {
    Dense(Box<[SampledRow]>),
    Indexed {
        unique: Box<[SampledRow]>,
        index: Box<[u32]>,
    },
}

impl Rows {
    #[inline]
    fn len(&self) -> usize {
        match self {
            Self::Dense(rows) => rows.len(),
            Self::Indexed { index, .. } => index.len(),
        }
    }

    #[inline]
    fn get(&self, i: usize) -> Option<&SampledRow> {
        match self {
            Self::Dense(rows) => rows.get(i),
            Self::Indexed { unique, index } => index.get(i).map(|&idx| &unique[idx as usize]),
        }
    }

    #[inline]
    fn at(&self, i: usize) -> &SampledRow {
        match self {
            Self::Dense(rows) => &rows[i],
            Self::Indexed { unique, index } => &unique[index[i] as usize],
        }
    }

    fn metadata_bytes(&self) -> usize {
        match self {
            Self::Dense(rows) => std::mem::size_of_val(rows.as_ref()),
            Self::Indexed { unique, index } => {
                std::mem::size_of_val(unique.as_ref()) + std::mem::size_of_val(index.as_ref())
            }
        }
    }
}

pub struct SampledRows {
    // The original scalar lookup identity lives exactly as long as its product.
    _lookup: Arc<dyn crate::metadata::ScalarOwner>,
    rows: Rows,
    heap: Arc<native_vk::graphics::GraphicsHeapArrayOwner>,
    pub(super) surfaces: Arc<[Surface]>,
    // Counts align with the identity-sorted surface inventory. A material can
    // subtract its small exception set without rescanning the shared catalogue.
    surface_rows: Box<[u32]>,
    deferred: usize,
}

impl SampledRows {
    pub fn new(
        rows: Vec<SampledRow>,
        lookup: Arc<dyn crate::metadata::ScalarOwner>,
        arrays: &SampledArrayOwner,
    ) -> Self {
        let len = rows.len();
        let mut surfaces = platform::fast_hash::FastHashMap::with_capacity_and_hasher(
            len.min(256),
            Default::default(),
        );
        let mut dedup: platform::fast_hash::FastHashMap<(u8, usize), u32> =
            platform::fast_hash::FastHashMap::with_capacity_and_hasher(len, Default::default());
        let mut unique: Vec<SampledRow> = Vec::with_capacity(len);
        let mut index: Vec<u32> = Vec::with_capacity(len);
        let mut has_dups = false;
        let mut deferred = 0;
        for row in rows {
            let key = match &row {
                SampledRow::Ready(view) => {
                    let surface = view.surface();
                    surfaces
                        .entry(surface.identity())
                        .and_modify(|(_, count): &mut (Surface, u32)| *count += 1)
                        .or_insert_with(|| (surface.clone(), 1));
                    (0u8, Arc::as_ptr(&view.0) as usize)
                }
                SampledRow::Captured(image) => {
                    deferred += 1;
                    (1u8, Arc::as_ptr(image) as *const () as usize)
                }
            };
            if let Some(&idx) = dedup.get(&key) {
                has_dups = true;
                index.push(idx);
            } else {
                let idx = unique.len() as u32;
                dedup.insert(key, idx);
                unique.push(row);
                index.push(idx);
            }
        }
        let mut surfaces: Vec<_> = surfaces.into_iter().collect();
        surfaces.sort_unstable_by_key(|(identity, _)| *identity);
        let (surfaces, surface_rows): (Vec<_>, Vec<_>) =
            surfaces.into_iter().map(|(_, entry)| entry).unzip();
        let rows = if has_dups {
            Rows::Indexed {
                unique: unique.into_boxed_slice(),
                index: index.into_boxed_slice(),
            }
        } else {
            Rows::Dense(unique.into_boxed_slice())
        };
        Self {
            _lookup: lookup,
            heap: arrays.lend(len as u32),
            rows,
            surfaces: surfaces.into(),
            surface_rows: surface_rows.into_boxed_slice(),
            deferred,
        }
    }

    pub fn get(&self, element: usize) -> Option<&SampledRow> {
        self.rows.get(element)
    }

    fn excluding_surfaces(&self, exceptions: &[usize]) -> Option<Arc<[usize]>> {
        if exceptions.is_empty() {
            return None;
        }
        let mut excluded = exceptions
            .iter()
            .filter_map(|&i| match self.rows.at(i) {
                SampledRow::Ready(view) => Some(
                    self.surfaces
                        .binary_search_by_key(&view.surface().identity(), Surface::identity)
                        .expect("original sampled surface membership"),
                ),
                SampledRow::Captured(_) => None,
            })
            .collect::<Vec<_>>();
        excluded.sort_unstable();
        let removed = excluded
            .chunk_by(|a, b| a == b)
            .filter_map(|run| (run.len() == self.surface_rows[run[0]] as usize).then_some(run[0]))
            .collect::<Vec<_>>();
        (!removed.is_empty()).then(|| removed.into())
    }
}

/// Binding and ordinal placement of a shared catalogue. Mandatory exceptions
/// are in the material's concrete descriptor list, with these same ordinals.
pub struct SampledGroup {
    rows: Arc<SampledRows>,
    binding: u32,
    first: usize,
    exceptions: smallvec::SmallVec<[usize; 4]>,
    // Sorted indices into `rows.surfaces` whose every occurrence is excepted.
    // The shared catalogue may retain their old physical views, but this group
    // cannot execute them or import their backing.
    excluded_surfaces: Option<Arc<[usize]>>,
    deferred: usize,
}

impl SampledGroup {
    pub fn new(
        rows: Arc<SampledRows>,
        binding: u32,
        first: usize,
        exceptions: Vec<usize>,
    ) -> Result<Self, Error> {
        if rows.rows.len() > u32::MAX as usize
            || rows.rows.len().checked_add(first).is_none()
            || exceptions.windows(2).any(|w| w[0] >= w[1])
            || exceptions.last().is_some_and(|&i| i >= rows.rows.len())
        {
            return Err(Error::Invalid("invalid shared sampled material group"));
        }
        let excluded_surfaces = rows.excluding_surfaces(&exceptions);
        Ok(Self {
            deferred: rows.deferred
                - exceptions
                    .iter()
                    .filter(|&&i| rows.rows.at(i).deferred())
                    .count(),
            excluded_surfaces,
            rows,
            binding,
            first,
            exceptions: exceptions.into_iter().collect(),
        })
    }

    fn optional_rows(&self) -> impl Iterator<Item = (usize, &SampledRow)> + '_ {
        (0..self.rows.rows.len())
            .filter(|i| self.exceptions.binary_search(i).is_err())
            .map(|i| (i, self.rows.rows.at(i)))
    }

    pub(super) fn range(&self) -> std::ops::Range<usize> {
        self.first..self.first + self.rows.rows.len()
    }

    pub(super) fn slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.optional_rows().map(|(i, _)| self.first + i)
    }

    pub(super) fn lookup(&self, slot: usize) -> Option<(usize, &SampledRow)> {
        let i = slot.checked_sub(self.first)?;
        if self.exceptions.binary_search(&i).is_ok() {
            return None;
        }
        Some((i, self.rows.get(i)?))
    }

    pub(super) fn logical(&self, slot: usize) -> Option<Descriptor> {
        let (i, row) = self.lookup(slot)?;
        Some(self.descriptor(
            i,
            match row {
                SampledRow::Ready(view) => DescriptorValue::OrderedSampled(view.clone()),
                SampledRow::Captured(image) => DescriptorValue::DeferredSampled(image.clone()),
            },
        ))
    }

    fn descriptor(&self, i: usize, value: DescriptorValue) -> Descriptor {
        Descriptor {
            write: false,
            binding: self.binding,
            element: i as u32,
            value,
        }
    }

    pub(super) fn count(&self) -> usize {
        self.rows.rows.len() - self.exceptions.len()
    }

    pub(super) fn deferred(&self) -> usize {
        self.deferred
    }

    pub(super) fn heap_count(&self) -> u32 {
        self.rows.rows.len() as u32
    }
    pub(super) fn heap_owner(&self) -> &Arc<native_vk::graphics::GraphicsHeapArrayOwner> {
        &self.rows.heap
    }

    pub(super) fn binding(&self) -> u32 {
        self.binding
    }

    pub(super) fn surfaces(&self) -> SurfaceSlice {
        match &self.excluded_surfaces {
            None => SurfaceSlice::Dense(self.rows.surfaces.clone()),
            Some(excluded) => SurfaceSlice::Excluding {
                surfaces: self.rows.surfaces.clone(),
                excluded: excluded.clone(),
            },
        }
    }

    pub(super) fn refers_to(&self, query: &impl crate::ResourceQuery) -> bool {
        self.surfaces().iter().any(|s| query.surface(s))
            || self.optional_rows().any(|(_, row)| match row {
                SampledRow::Captured(image) => query.storage(image.storage()),
                _ => false,
            })
    }
}

impl SampledRows {
    /// Array-local charge. The logical catalogue charges the shared scalar
    /// owner separately.
    pub fn retained_metadata_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + 2 * std::mem::size_of::<usize>()
            + self.rows.metadata_bytes()
            + crate::metadata::arc(&self.surfaces)
            + std::mem::size_of_val(self.surface_rows.as_ref())
    }
}
impl SampledGroup {
    pub(super) fn private_bytes(&self) -> usize {
        std::mem::size_of_val(self.exceptions.as_slice())
            + self
                .excluded_surfaces
                .as_ref()
                .map_or(0, crate::metadata::arc)
    }
}
