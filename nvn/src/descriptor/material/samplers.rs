//! Original immutable sampler arrays stay typed through material selection.
//! Their native table carries bytes only; this owner retains the actual samplers.
use super::super::{Sampler, heap::error};
use super::*;
use crate::context::Context;
use native_vk::graphics::GraphicsHeapBindingArray;
use std::ops::Range;

#[derive(Clone)]
pub struct SamplerArray(Arc<Array>);
struct Array {
    values: Arc<[Sampler]>,
    heap: Option<GraphicsHeapBindingArray>,
}
impl SamplerArray {
    pub fn new(values: Arc<[Sampler]>) -> Result<Self, Error> {
        let first = values
            .first()
            .ok_or(Error::Invalid("empty sampler array"))?;
        if values.len() > u32::MAX as usize {
            return Err(Error::Invalid("sampler array count overflow"));
        }
        if values.iter().any(|s| !Arc::ptr_eq(&s.0.ctx, &first.0.ctx)) {
            return Err(Error::WrongDevice);
        }
        let heap = if first.0.ctx.caps.graphics_descriptor_heap {
            let rows = values
                .iter()
                .map(|s| {
                    s.0.heap
                        .clone()
                        .ok_or(Error::Invalid("sampler has no native heap encoding"))
                })
                .collect::<Result<_, _>>()?;
            Some(
                first
                    .0
                    .ctx
                    .renderer
                    .graphics_heap_binding_array(rows)
                    .map_err(error)?,
            )
        } else {
            None
        };
        Ok(Self(Arc::new(Array { values, heap })))
    }
    pub fn len(&self) -> usize {
        self.0.values.len()
    }
    pub fn retained_metadata_bytes(&self) -> usize {
        std::mem::size_of::<Array>()
            + 4 * std::mem::size_of::<usize>()
            + std::mem::size_of_val(self.0.values.as_ref())
            + self
                .0
                .heap
                .as_ref()
                .map_or(0, GraphicsHeapBindingArray::metadata_bytes)
    }
    pub fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        let arc = 2 * std::mem::size_of::<usize>();
        if !visit(
            Arc::as_ptr(&self.0) as usize,
            std::mem::size_of::<Array>() + arc,
            0,
        ) {
            return;
        }
        visit(
            self.0.values.as_ptr() as usize,
            std::mem::size_of_val(self.0.values.as_ref()) + arc,
            0,
        );
        if let Some(heap) = &self.0.heap {
            heap.visit_metadata(visit);
        }
    }
    pub(crate) fn heap(&self, ctx: &Context) -> Result<&GraphicsHeapBindingArray, Error> {
        if !std::ptr::eq(ctx, self.0.values[0].0.ctx.as_ref()) {
            return Err(Error::WrongDevice);
        }
        self.0
            .heap
            .as_ref()
            .ok_or(Error::Invalid("sampler array has no native heap encoding"))
    }
}

#[derive(Clone)]
pub struct SamplerGroup {
    binding: u32,
    first: usize,
    rows: SamplerArray,
}
impl SamplerGroup {
    pub fn new(binding: u32, first: usize, rows: SamplerArray) -> Result<Self, Error> {
        first
            .checked_add(rows.len())
            .ok_or(Error::Invalid("sampler ordinal overflow"))?;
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
    pub(super) fn range(&self) -> Range<usize> {
        self.first..self.first + self.count()
    }
    pub(crate) fn heap(&self, ctx: &Context) -> Result<&GraphicsHeapBindingArray, Error> {
        self.rows.heap(ctx)
    }
    pub(crate) fn descriptors(&self) -> impl ExactSizeIterator<Item = Descriptor> + '_ {
        self.rows
            .0
            .values
            .iter()
            .enumerate()
            .map(|(element, sampler)| Descriptor {
                write: false,
                binding: self.binding,
                element: element as u32,
                value: DescriptorValue::Sampler(sampler.clone()),
            })
    }
    pub(super) fn same(&self, other: &Self) -> bool {
        self.binding == other.binding
            && self.first == other.first
            && Arc::ptr_eq(&self.rows.0, &other.rows.0)
    }
    pub(super) fn launch_key(&self) -> (u32, usize, usize) {
        (self.binding, self.first, Arc::as_ptr(&self.rows.0) as usize)
    }
    pub(super) fn visit_metadata(&self, visit: &mut dyn FnMut(usize, usize, usize) -> bool) {
        self.rows.visit_metadata(visit);
    }
}
