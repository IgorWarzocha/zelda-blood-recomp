//! Retained device addresses. A guest-derived address carries its original mapping incarnation.
use crate::{
    Device, Error, Pool,
    allocation::Span,
    map::{Mapping, Owners},
};
use std::sync::Arc;

#[derive(Clone)]
enum Origin {
    Anonymous,
    Row(Arc<Mapping>),
    Affine(Arc<Vec<Arc<Mapping>>>),
}

impl Origin {
    fn mappings(&self) -> &[Arc<Mapping>] {
        match self {
            Self::Row(row) => std::slice::from_ref(row),
            Self::Affine(rows) => rows.as_slice(),
            Self::Anonymous => &[],
        }
    }
}

#[derive(Clone)]
pub struct PhysicalSlice {
    pub(crate) span: Span,
    origin: Origin,
    private_data: bool,
    draw_operand: bool,
    pub(crate) writable: bool,
}
impl PhysicalSlice {
    pub(crate) fn bound(span: Span, owners: Owners) -> Self {
        Self {
            origin: match owners {
                Owners::One(row) => Origin::Row(row),
                Owners::Run(rows) => Origin::Affine(Arc::new(rows)),
            },
            span,
            private_data: false,
            draw_operand: false,
            writable: true,
        }
    }

    /// All original mapping owners survive even when this slice narrows the
    /// physical read footprint of a larger declared guest binding.
    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.origin
            .mappings()
            .iter()
            .map(|mapping| crate::MapWitness(Arc::clone(mapping)))
    }

    /// Weak per-page witnesses for caches that must invalidate only when this
    /// slice's own mappings are removed, without retaining backing buffers.
    pub fn weak_mapping_witnesses(&self) -> Box<[crate::WeakMapWitness]> {
        self.origin
            .mappings()
            .iter()
            .map(|mapping| crate::WeakMapWitness(Arc::downgrade(mapping)))
            .collect()
    }

    pub(crate) fn guest_mapped(&self) -> bool {
        !self.origin.mappings().is_empty()
    }

    /// Retain complete affine geometry with every original mapping owner.
    /// A narrowed projection never discards rows from its source binding.
    pub fn binding_span(&self) -> Option<crate::BindingSpan> {
        if self.private_data || self.draw_operand || !self.writable {
            return None;
        }
        crate::BindingSpan::new(self, self.origin.mappings())
    }

    /// Check the original mapping incarnations without copying their owners.
    /// This grants no current-byte, alias, device or vacant-range authority.
    pub fn mappings_current(&self) -> bool {
        self.origin
            .mappings()
            .iter()
            .all(|mapping| mapping.current())
    }

    pub(crate) fn private(span: Span, writable: bool) -> Self {
        Self {
            span,
            origin: Origin::Anonymous,
            private_data: true,
            draw_operand: false,
            writable,
        }
    }

    pub(crate) fn draw_operand(span: Span) -> Self {
        Self {
            span,
            origin: Origin::Anonymous,
            private_data: true,
            draw_operand: true,
            writable: true,
        }
    }
    pub(crate) fn same_range(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.span.buffer, &other.span.buffer)
            && self.span.offset == other.span.offset
            && self.span.len == other.span.len
    }
    pub fn address(&self) -> u64 {
        self.span.buffer.address + self.span.offset
    }

    /// Address of this slice in its original admitted NVN mapping, if any.
    /// Diagnostic identity only; no CPU visibility or mapping grant.
    pub fn diagnostic_guest_address(&self) -> Option<u64> {
        self.origin.mappings().first()?.guest_at(self.span.offset)
    }
    pub fn is_private_data(&self) -> bool {
        self.private_data
    }

    pub(crate) fn is_pool_slice(&self) -> bool {
        matches!(&self.origin, Origin::Anonymous) && !self.private_data
    }
    pub fn size(&self) -> u64 {
        self.span.len
    }
    pub fn slice(&self, offset: u64, size: u64) -> Result<Self, Error> {
        if size == 0 || offset > self.size() || size > self.size() - offset {
            return Err(Error::Invalid("physical slice bounds"));
        }
        Ok(Self {
            span: self.span.slice(offset, size),
            origin: self.origin.clone(),
            private_data: self.private_data,
            draw_operand: self.draw_operand,
            writable: self.writable,
        })
    }
}
impl Pool {
    pub fn slice(&self, offset: u64, size: u64) -> Result<PhysicalSlice, Error> {
        if size == 0 || offset > self.size() || size > self.size() - offset {
            return Err(Error::Invalid("pool slice bounds"));
        }
        Ok(PhysicalSlice {
            span: Span {
                buffer: self.0.clone(),
                offset: self.0.base_offset + offset,
                len: size,
            },
            origin: Origin::Anonymous,
            private_data: false,
            draw_operand: false,
            writable: true,
        })
    }
}
impl Device {
    pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
        self.preparation.binding_tail(guest)
    }

    pub fn mapping_revision(&self) -> u64 {
        self.maps.revision()
    }

    pub fn binding(&self, guest: u64, size: u64) -> Result<PhysicalSlice, Error> {
        self.preparation.binding(guest, size)
    }
    pub fn constant(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        self.preparation.constant(bytes)
    }
    pub fn capture_upload<E>(
        &self,
        len: usize,
        error: impl Fn(Error) -> E,
        fill: impl for<'a> FnOnce(&'a mut [std::mem::MaybeUninit<u8>]) -> Result<&'a [u8], E>,
    ) -> Result<PhysicalSlice, E> {
        self.preparation.capture_upload(len, error, fill)
    }
    pub fn private_data(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        self.preparation.private_data(bytes)
    }
    /// Device verdict address and whether an explicitly requested source
    /// should emit its packet ranges.
    pub fn fault_lane(&self, source: &[u8; 32]) -> Result<(u64, bool), Error> {
        self.preparation.fault_lane(source)
    }
    pub fn trace_fault_source(&self, source: &[u8; 32]) -> bool {
        self.preparation.trace_fault_source(source)
    }
    pub fn begin_read_physical_ranges(
        &mut self,
        ranges: &[PhysicalSlice],
    ) -> Result<crate::Readback, Error> {
        self.read_sources(ranges.iter().map(crate::resource_read::Source::Buffer))
    }
}
#[derive(Clone)]
pub struct PhysicalUse {
    pub range: PhysicalSlice,
    pub write: bool,
    pub read_role: PhysicalReadRole,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PhysicalReadRole {
    Private,
    Uniform,
    Storage,
    DescriptorBuffer(u32),
}
