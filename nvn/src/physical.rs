//! Retained device addresses. A guest-derived address carries its original mapping incarnation.
use crate::{
    Device, Error, Pool, Recorder,
    allocation::Span,
    map::{Mapping, Owners},
};
use std::sync::{Arc, Weak};
pub(crate) mod inputs;
pub(crate) use inputs::Effects as InputEffects;
pub(crate) use inputs::Group as InputGroup;
pub use inputs::{PhysicalInputs, ShaderInputs};
#[derive(Clone)]
enum Origin {
    Anonymous,
    Row(Arc<Mapping>),
    Affine(Arc<Vec<Arc<Mapping>>>),
    Prepared(Arc<crate::program::shader_data::Receipt>),
}

impl Origin {
    fn mappings(&self) -> &[Arc<Mapping>] {
        match self {
            Self::Row(row) => std::slice::from_ref(row),
            Self::Affine(rows) => rows.as_slice(),
            _ => &[],
        }
    }
}

/// All slices of one buffer share its exact lease. A weak owner charges that
/// lease without retaining it, other leases in its block, or byte authority.
#[derive(Clone)]
pub struct AllocationWitness {
    owner: Weak<crate::allocation::Buffer>,
    bytes: u64,
}
impl AllocationWitness {
    pub fn identity(&self) -> usize {
        self.owner.as_ptr() as usize
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn has_owner(&self) -> bool {
        self.owner.strong_count() != 0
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
    pub fn allocation_witness(&self) -> AllocationWitness {
        AllocationWitness {
            owner: Arc::downgrade(&self.span.buffer),
            bytes: self.span.buffer.memory.bytes,
        }
    }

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

    pub(crate) fn referred_by(&self, query: &impl crate::ResourceQuery) -> bool {
        query.physical(self.address(), self.size())
            || self
                .origin
                .mappings()
                .iter()
                .any(|mapping| mapping.referred_by(query))
    }

    pub(crate) fn private(span: Span, writable: bool) -> Self {
        Self::prepared(span, writable, None)
    }

    pub(crate) fn draw_operand(span: Span) -> Self {
        let mut slice = Self::private(span, true);
        slice.draw_operand = true;
        slice
    }

    pub(crate) fn prepared(
        span: Span,
        writable: bool,
        prepared: Option<Arc<crate::program::shader_data::Receipt>>,
    ) -> Self {
        Self {
            span,
            origin: prepared.map_or(Origin::Anonymous, Origin::Prepared),
            private_data: true,
            draw_operand: false,
            writable,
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

    pub fn immutable_word(&self, offset: u64) -> Option<u32> {
        if !self.private_data
            || self.writable
            || matches!(&self.origin, Origin::Prepared(state) if state.ready().ok() != Some(true))
        {
            return None;
        }
        crate::upload_arena::Mapped::immutable_word(&self.span, offset)
    }
    pub fn upload_witness(&self) -> Option<crate::UploadWitness> {
        if !self.private_data || self.writable {
            return None;
        }
        crate::UploadWitness::transfer(&self.span)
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
    pub fn prepare_shader_data(
        &self,
        len: usize,
        writable: bool,
        pool: Option<&crate::RecordingPool>,
        produce: impl FnOnce(u64, &mut [u8]) -> Result<(), Error> + Send + 'static,
    ) -> Result<PhysicalSlice, Error> {
        self.preparation
            .prepare_shader_data(len, writable, pool, produce)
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
impl Recorder<'_> {
    pub(crate) fn admit_upload(&mut self, upload: &Arc<crate::program::shader_data::Receipt>) {
        if self.upload_ids.capacity() == 0 {
            self.upload_ids.reserve(32);
        }
        if self.upload_ids.insert(Arc::as_ptr(upload) as usize) {
            self.prepared_uploads.push(upload.clone());
        }
    }

    #[inline]
    pub(crate) fn admit_mapping(&mut self, mapping: &Arc<Mapping>) -> Result<(), Error> {
        let ptr = Arc::as_ptr(mapping) as usize;
        if self.recent_mappings.contains(ptr) {
            return Ok(());
        }
        self.admit_mapping_slow(mapping, ptr)
    }

    #[cold]
    #[inline(never)]
    fn admit_mapping_slow(&mut self, mapping: &Arc<Mapping>, ptr: usize) -> Result<(), Error> {
        if self.used.capacity() == 0 {
            self.used.reserve(32);
        }
        use std::collections::hash_map::Entry;
        match self.used.entry(mapping.start) {
            Entry::Occupied(entry) if Arc::ptr_eq(entry.get(), mapping) => {
                self.recent_mappings.remember(ptr);
            }
            Entry::Vacant(entry) if mapping.current() => {
                entry.insert(mapping.clone());
                self.recent_mappings.remember(ptr);
                if let Some(journal) = &mut self.detached {
                    journal.new_mappings.push(mapping.start);
                }
            }
            _ => return Err(Error::StaleMapping),
        }
        Ok(())
    }

    pub fn clear_physical(&mut self, s: &PhysicalSlice, word: u32) -> Result<(), Error> {
        if s.span.offset % 4 != 0 || s.size() % 4 != 0 {
            return Err(Error::Invalid("unaligned physical fill"));
        }
        self.attach(s, false, true, true)?;
        self.ops.push(crate::commands::Op::Fill {
            dst: s.span.clone(),
            word,
        });
        Ok(())
    }
    pub fn upload_physical(
        &mut self,
        destination: &PhysicalSlice,
        bytes: &[u8],
    ) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let dst = destination.slice(0, bytes.len() as u64)?;
        self.attach(&dst, false, true, true)?;
        self.ops.push(crate::commands::Op::Copy {
            origin: crate::commands::CopyOrigin::Upload,
            src: self.uploads.capture(self.ctx, bytes)?,
            dst: dst.span,
        });
        Ok(())
    }
    pub(crate) fn attach(
        &mut self,
        s: &PhysicalSlice,
        read: bool,
        write: bool,
        overwrite: bool,
    ) -> Result<(), Error> {
        self.attach_at(s, self.ops.len(), read, write, overwrite)
    }

    pub(crate) fn attach_at(
        &mut self,
        s: &PhysicalSlice,
        index: usize,
        read: bool,
        write: bool,
        overwrite: bool,
    ) -> Result<(), Error> {
        self.admit_physical(s, read, write, overwrite)?;
        if !s.private_data {
            crate::program::note(self.physical, index, &s.span, read, write, overwrite);
        }
        Ok(())
    }

    /// Mapping, permissions and uploads are qualified on the original slice.
    /// Launches publish their physical byte effects from their canonical uses.
    pub(crate) fn admit_physical(
        &mut self,
        s: &PhysicalSlice,
        read: bool,
        write: bool,
        overwrite: bool,
    ) -> Result<(), Error> {
        self.admit_physical_subslice(s, 0, s.size(), read, write, overwrite)
    }

    /// Admit a validated sub-range `[sub_offset .. sub_offset + sub_len]` of `s`
    /// without cloning and dropping a throwaway `PhysicalSlice` (`Arc<Buffer>` + `Origin`).
    #[inline]
    pub(crate) fn admit_physical_subslice(
        &mut self,
        s: &PhysicalSlice,
        sub_offset: u64,
        sub_len: u64,
        read: bool,
        write: bool,
        overwrite: bool,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.ctx, &s.span.buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        if write && !s.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        let first = match &s.origin {
            Origin::Anonymous => return Ok(()),
            Origin::Prepared(prepared) => {
                self.admit_upload(prepared);
                return Ok(());
            }
            Origin::Row(m) => {
                self.admit_mapping(m)?;
                m
            }
            Origin::Affine(rows) => {
                let Some(first) = rows.first() else {
                    return Ok(());
                };
                for m in rows.iter() {
                    self.admit_mapping(m)?;
                }
                first
            }
        };
        let va = first
            .guest_at(s.span.offset + sub_offset)
            .ok_or(Error::Invalid("affine mapping origin"))?;
        if let Some(journal) = &mut self.detached {
            journal.uses.push(crate::commands::LogicalUse::Operand(
                va,
                va + sub_len,
                read,
                write,
                overwrite,
            ));
        } else {
            self.footprint
                .use_operand(va, va + sub_len, read, write, overwrite);
        }
        Ok(())
    }
    pub fn copy_physical(
        &mut self,
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
    ) -> Result<(), Error> {
        self.copy_physical_origin(src, dst, size, crate::commands::CopyOrigin::Operand)
    }

    /// Patch one fresh indirect draw input. Its allocation is neither guest
    /// mapped nor a retained payload; only the owning draw may observe it.
    pub fn patch_draw_operand(
        &mut self,
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
    ) -> Result<(), Error> {
        if !dst.draw_operand {
            return Err(Error::Invalid(
                "indirect draw patch lacks private operand owner",
            ));
        }
        self.copy_physical_origin(src, dst, size, crate::commands::CopyOrigin::DrawOperand)
    }

    fn copy_physical_origin(
        &mut self,
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
        origin: crate::commands::CopyOrigin,
    ) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let src = src.slice(0, size)?;
        let dst = dst.slice(0, size)?;
        self.attach(&src, true, false, false)?;
        self.attach(&dst, false, true, true)?;
        if src.span.overlaps(&dst.span) {
            return Err(Error::Invalid("overlapping direct physical copy"));
        }
        self.ops.push(crate::commands::Op::Copy {
            src: src.span,
            dst: dst.span,
            origin,
        });
        Ok(())
    }
}
