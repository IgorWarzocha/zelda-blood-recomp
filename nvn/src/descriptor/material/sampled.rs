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

pub struct SampledRows {
    // The original scalar lookup identity lives exactly as long as its product.
    lookup: Arc<dyn crate::metadata::ScalarOwner>,
    rows: Box<[SampledRow]>,
    heap: Arc<native_vk::graphics::GraphicsHeapArrayOwner>,
    pub(super) surfaces: Arc<[Surface]>,
    deferred: usize,
}

impl SampledRows {
    pub fn new(
        rows: Vec<SampledRow>,
        lookup: Arc<dyn crate::metadata::ScalarOwner>,
        arrays: &SampledArrayOwner,
    ) -> Self {
        let mut surfaces = HashMap::new();
        let mut deferred = 0;
        for row in &rows {
            match row {
                SampledRow::Ready(view) => {
                    let surface = view.surface();
                    surfaces
                        .entry(surface.identity())
                        .or_insert_with(|| surface.clone());
                }
                SampledRow::Captured(_) => deferred += 1,
            }
        }
        Self {
            lookup,
            heap: arrays.lend(rows.len() as u32),
            rows: rows.into_boxed_slice(),
            surfaces: surfaces.into_values().collect(),
            deferred,
        }
    }

    pub fn get(&self, element: usize) -> Option<&SampledRow> {
        self.rows.get(element)
    }
}

/// Binding and ordinal placement of a shared catalogue. Mandatory exceptions
/// are in the material's concrete descriptor list, with these same ordinals.
pub struct SampledGroup {
    rows: Arc<SampledRows>,
    binding: u32,
    first: usize,
    exceptions: Box<[usize]>,
    // Excepted ordinals are supplied by the material's concrete descriptors.
    // The shared catalogue may retain their old physical views, but this group
    // cannot execute them or import their backing.
    surfaces: Arc<[Surface]>,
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
        let mut group = Self {
            deferred: rows.deferred
                - exceptions
                    .iter()
                    .filter(|&&i| rows.rows[i].deferred())
                    .count(),
            surfaces: rows.surfaces.clone(),
            rows,
            binding,
            first,
            exceptions: exceptions.into_boxed_slice(),
        };
        if !group.exceptions.is_empty() {
            let mut surfaces = HashMap::new();
            for (_, row) in group.optional_rows() {
                if let SampledRow::Ready(view) = row {
                    let surface = view.surface();
                    surfaces
                        .entry(surface.identity())
                        .or_insert_with(|| surface.clone());
                }
            }
            // A surface shared with another included ordinal remains a use.
            // Lend the original inventory when excluding rows removes none.
            if surfaces.len() != group.rows.surfaces.len() {
                group.surfaces = surfaces.into_values().collect();
            }
        }
        Ok(group)
    }

    fn optional_rows(&self) -> impl Iterator<Item = (usize, &SampledRow)> + '_ {
        self.rows
            .rows
            .iter()
            .enumerate()
            .filter(|(i, _)| self.exceptions.binary_search(i).is_err())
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

    pub(super) fn surfaces(&self) -> &Arc<[Surface]> {
        &self.surfaces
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
    /// Metadata capacities only; sampled image storage remains separately owned.
    pub fn visit_metadata(&self, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
        use std::mem::{size_of, size_of_val};
        let arc = 2 * size_of::<usize>();
        if !visit(
            self as *const Self as usize,
            size_of::<Self>() + arc + size_of_val(self.rows.as_ref()),
            0,
        ) {
            return;
        }
        visit(
            self.surfaces.as_ptr() as usize,
            size_of_val(self.surfaces.as_ref()) + arc,
            0,
        );
        self.lookup.visit_metadata(visit);
    }
}
impl SampledGroup {
    pub(super) fn visit_metadata(&self, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
        if !self.exceptions.is_empty() {
            visit(
                self.exceptions.as_ptr() as usize,
                std::mem::size_of_val(self.exceptions.as_ref()),
                0,
            );
        }
        self.rows.visit_metadata(visit);
        if !Arc::ptr_eq(&self.surfaces, &self.rows.surfaces) {
            visit(
                self.surfaces.as_ptr() as usize,
                std::mem::size_of_val(self.surfaces.as_ref()) + 2 * std::mem::size_of::<usize>(),
                0,
            );
        }
    }
}

impl SampledRows {
    /// Array-local charge. The logical catalogue charges the shared scalar
    /// owner separately; visit_metadata also reaches it after that host retires.
    pub fn retained_metadata_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + 2 * std::mem::size_of::<usize>()
            + std::mem::size_of_val(self.rows.as_ref())
            + crate::metadata::arc(&self.surfaces)
    }
}
impl SampledGroup {
    pub(super) fn private_bytes(&self) -> usize {
        std::mem::size_of_val(self.exceptions.as_ref())
            + if Arc::ptr_eq(&self.surfaces, &self.rows.surfaces) {
                0
            } else {
                crate::metadata::arc(&self.surfaces)
            }
    }
}
