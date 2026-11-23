//! Complete read-only bindings keep original view pages and a consumed heap table.
//! Every current material still owns all targets and admits their full effects.
use super::*;
use crate::context::Context;
use native_vk::graphics::GraphicsHeapBindingArray;
use std::mem::{size_of, size_of_val};

pub struct SampledPage {
    views: Box<[TextureView]>,
}
impl SampledPage {
    pub fn new(views: Vec<TextureView>) -> Result<Self, Error> {
        let first = views.first().ok_or(Error::Invalid("empty sampled page"))?;
        for view in &views {
            if !Arc::ptr_eq(&view.surface().0.ctx, &first.surface().0.ctx) {
                return Err(Error::WrongDevice);
            }
            if !view
                .info()
                .usage
                .contains(ash::vk::ImageUsageFlags::SAMPLED)
            {
                return Err(Error::Invalid("sampled page view usage"));
            }
        }
        Ok(Self {
            views: views.into_boxed_slice(),
        })
    }
    pub fn reserved_metadata_bytes(rows: usize) -> usize {
        size_of::<Self>() + 2 * size_of::<usize>() + rows * size_of::<TextureView>()
    }
    pub fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        visit(
            self as *const Self as usize,
            Self::reserved_metadata_bytes(self.views.len()),
            0,
        );
    }
}

pub struct SampledArray {
    pages: Box<[(usize, Arc<SampledPage>)]>,
    count: usize,
    bytes: usize,
    heap: Option<GraphicsHeapBindingArray>,
    pub(super) effects: effects::Effects,
    pub(super) surfaces: Arc<[Surface]>,
}
impl SampledArray {
    pub fn new(pages: Vec<Arc<SampledPage>>) -> Result<Self, Error> {
        let ctx = &pages
            .first()
            .ok_or(Error::Invalid("empty sampled array"))?
            .views[0]
            .surface()
            .0
            .ctx;
        let mut count = 0usize;
        let mut effects = effects::Builder::default();
        let mut surfaces = HashMap::new();
        let mut encodings = Vec::new();
        let mut placed = Vec::with_capacity(pages.len());
        for page in &pages {
            if !Arc::ptr_eq(ctx, &page.views[0].surface().0.ctx) {
                return Err(Error::WrongDevice);
            }
            placed.push((count, page.clone()));
            count = count
                .checked_add(page.views.len())
                .filter(|&n| n <= u32::MAX as usize)
                .ok_or(Error::Invalid("sampled array count overflow"))?;
            for view in &page.views {
                effects.view(view, false);
                surfaces
                    .entry(view.surface().identity())
                    .or_insert_with(|| view.surface().clone());
                if ctx.caps.graphics_descriptor_heap {
                    encodings.push(
                        view.0.heap[0]
                            .clone()
                            .ok_or(Error::Invalid("sampled view has no heap encoding"))?,
                    );
                }
            }
        }
        let heap = if ctx.caps.graphics_descriptor_heap {
            Some(
                ctx.renderer
                    .graphics_heap_binding_array(encodings)
                    .map_err(super::super::heap::error)?,
            )
        } else {
            None
        };
        let effects = effects.finish();
        let pages = placed.into_boxed_slice();
        let surfaces: Arc<[Surface]> = surfaces.into_values().collect();
        let bytes = size_of::<Self>()
            + 2 * size_of::<usize>()
            + size_of_val(pages.as_ref())
            + crate::metadata::arc(&surfaces)
            + effects.private_bytes()
            + heap
                .as_ref()
                .map_or(0, GraphicsHeapBindingArray::metadata_bytes);
        Ok(Self {
            pages,
            count,
            bytes,
            heap,
            effects,
            surfaces,
        })
    }
    pub fn len(&self) -> usize {
        self.count
    }
    pub(super) fn get(&self, ordinal: usize) -> Option<&TextureView> {
        let page = self.pages.get(
            self.pages
                .partition_point(|(first, _)| *first <= ordinal)
                .checked_sub(1)?,
        )?;
        page.1.views.get(ordinal - page.0)
    }
    fn views(&self) -> impl Iterator<Item = &TextureView> {
        self.pages.iter().flat_map(|(_, page)| page.views.iter())
    }
    pub fn shared_texture_effects(&self) -> impl Iterator<Item = &Arc<crate::TextureEffects>> {
        self.effects.shared()
    }
    /// Native page payload is charged at its original host page. Original view
    /// profiles are separate shared allocations; this counts the composed product.
    pub fn retained_metadata_bytes(&self) -> usize {
        // The completed table's physical storage and cells retain their native
        // heap budgets. Immutable host capacities are measured only at admission.
        self.bytes
    }
    pub fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        if !visit(
            self as *const Self as usize,
            size_of::<Self>()
                + 2 * size_of::<usize>()
                + size_of_val(self.pages.as_ref())
                + self.effects.segment_bytes(),
            0,
        ) {
            return;
        }
        for (_, page) in &self.pages {
            page.visit_metadata(visit);
        }
        visit(
            self.surfaces.as_ptr() as usize,
            crate::metadata::arc(&self.surfaces),
            0,
        );
        self.effects.visit_metadata(visit);
        if let Some(heap) = &self.heap {
            heap.visit_metadata(visit);
        }
    }
}

#[derive(Clone)]
pub struct SampledBinding {
    binding: u32,
    first: usize,
    rows: Arc<SampledArray>,
}
impl SampledBinding {
    pub fn new(binding: u32, first: usize, rows: Arc<SampledArray>) -> Result<Self, Error> {
        first
            .checked_add(rows.len())
            .ok_or(Error::Invalid("sampled ordinal overflow"))?;
        Ok(Self {
            binding,
            first,
            rows,
        })
    }
    pub fn binding(&self) -> u32 {
        self.binding
    }
    pub fn count(&self) -> usize {
        self.rows.len()
    }
    pub(super) fn range(&self) -> std::ops::Range<usize> {
        self.first..self.first + self.count()
    }
    pub(super) fn get(&self, ordinal: usize) -> Option<&TextureView> {
        self.rows.get(ordinal.checked_sub(self.first)?)
    }
    pub(crate) fn heap(&self, ctx: &Context) -> Result<&GraphicsHeapBindingArray, Error> {
        if !std::ptr::eq(ctx, self.rows.pages[0].1.views[0].surface().0.ctx.as_ref()) {
            return Err(Error::WrongDevice);
        }
        self.rows
            .heap
            .as_ref()
            .ok_or(Error::Invalid("sampled array has no native heap encoding"))
    }
    pub(super) fn logical(&self, ordinal: usize) -> Option<Descriptor> {
        Some(Descriptor {
            binding: self.binding,
            element: u32::try_from(ordinal.checked_sub(self.first)?).ok()?,
            write: false,
            value: DescriptorValue::Texture(self.get(ordinal)?.clone()),
        })
    }
    pub(crate) fn descriptors(&self) -> impl Iterator<Item = Descriptor> + '_ {
        self.rows
            .views()
            .enumerate()
            .map(|(element, view)| Descriptor {
                binding: self.binding,
                element: element as u32,
                write: false,
                value: DescriptorValue::Texture(view.clone()),
            })
    }
    pub(super) fn surfaces(&self) -> &Arc<[Surface]> {
        &self.rows.surfaces
    }
    pub(super) fn effects(&self) -> &effects::Effects {
        &self.rows.effects
    }
    pub(super) fn same(&self, other: &Self) -> bool {
        self.binding == other.binding
            && self.first == other.first
            && Arc::ptr_eq(&self.rows, &other.rows)
    }
    pub(super) fn launch_key(&self) -> (u32, usize, usize) {
        (self.binding, self.first, Arc::as_ptr(&self.rows) as usize)
    }
    pub(super) fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        self.rows.visit_metadata(visit);
    }
}

#[derive(Clone)]
pub(super) struct Accesses<'a> {
    arrays: std::slice::Iter<'a, SampledBinding>,
    current: effects::Iter<'a>,
    remaining: usize,
}
impl<'a> Accesses<'a> {
    pub fn new(material: &'a Material) -> Self {
        let current = material.textures.iter(false);
        Self {
            remaining: current.len()
                + material
                    .arrays
                    .iter()
                    .map(|a| a.effects().iter(false).len())
                    .sum::<usize>(),
            arrays: material.arrays.iter(),
            current,
        }
    }
}
impl<'a> Iterator for Accesses<'a> {
    type Item = &'a TextureAccess;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(row) = self.current.next() {
                self.remaining -= 1;
                return Some(row);
            }
            self.current = self.arrays.next()?.effects().iter(false);
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}
impl ExactSizeIterator for Accesses<'_> {}
