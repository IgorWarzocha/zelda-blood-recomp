//! Retained device addresses. A guest-derived address carries its original mapping incarnation.
use crate::{Device, Error, Pool, Recorder, allocation::Span, map::Owners};
use std::{collections::BTreeMap, sync::Arc};
struct Origin {
    va: u64,
    offset: u64,
    revision: u64,
    owners: Owners,
}
#[derive(Clone)]
pub struct PhysicalSlice {
    pub(crate) span: Span,
    origin: Option<Arc<Origin>>,
    private_data: bool,
    pub(crate) writable: bool,
    prepared: Option<Arc<crate::program::shader_data::Receipt>>,
}
impl PhysicalSlice {
    /// All original mapping owners survive even when this slice narrows the
    /// physical read footprint of a larger declared guest binding.
    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.origin
            .iter()
            .flat_map(|origin| origin.owners.rows())
            .map(|mapping| crate::MapWitness(Arc::clone(mapping)))
    }

    pub(crate) fn referred_by(&self, query: &impl crate::ResourceQuery) -> bool {
        query.physical(self.address(), self.size())
            || self.origin.as_ref().is_some_and(|origin| {
                origin
                    .owners
                    .rows()
                    .iter()
                    .any(|mapping| mapping.referred_by(query))
            })
    }

    pub(crate) fn private(span: Span, writable: bool) -> Self {
        Self::prepared(span, writable, None)
    }

    pub(crate) fn prepared(
        span: Span,
        writable: bool,
        prepared: Option<Arc<crate::program::shader_data::Receipt>>,
    ) -> Self {
        Self {
            span,
            origin: None,
            private_data: true,
            writable,
            prepared,
        }
    }
    pub fn address(&self) -> u64 {
        self.span.buffer.address + self.span.offset
    }
    pub fn is_private_data(&self) -> bool {
        self.private_data
    }

    pub fn immutable_word(&self, offset: u64) -> Option<u32> {
        if !self.private_data
            || self.writable
            || self
                .prepared
                .as_ref()
                .is_some_and(|state| state.ready().ok() != Some(true))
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
        self.origin.is_none() && !self.private_data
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
            writable: self.writable,
            prepared: self.prepared.clone(),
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
                offset,
                len: size,
            },
            origin: None,
            private_data: false,
            writable: true,
            prepared: None,
        })
    }
}
impl Device {
    pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
        let (row, span) = self.maps.tail(guest)?;
        Ok(self.bound(guest, span, Owners::One(row)))
    }

    fn bound(&self, guest: u64, span: Span, owners: Owners) -> PhysicalSlice {
        let origin = Arc::new(Origin {
            va: guest,
            offset: span.offset,
            revision: self.maps.revision,
            owners,
        });
        PhysicalSlice {
            span,
            origin: Some(origin),
            private_data: false,
            writable: true,
            prepared: None,
        }
    }
    pub fn mapping_revision(&self) -> u64 {
        self.maps.revision
    }
    /// Resident pieces of a declared shader aperture, with lifetime receipts
    /// for the holes. An aperture does not prove the guest will access it.
    pub fn binding_parts(
        &mut self,
        guest: u64,
        size: u64,
        missing: &mut Vec<crate::MapVacancy>,
    ) -> Result<Vec<(u64, PhysicalSlice)>, Error> {
        Ok(self
            .maps
            .covered(guest, size, missing)?
            .into_iter()
            .map(|r| (r.guest, self.bound(r.guest, r.span, r.owners)))
            .collect())
    }
    pub fn binding(&self, guest: u64, size: u64) -> Result<PhysicalSlice, Error> {
        if size != 0 {
            let (row, span) = self.maps.tail(guest)?;
            if size <= span.len {
                return Ok(self.bound(guest, span.slice(0, size), Owners::One(row)));
            }
        }
        let mut used = BTreeMap::new();
        let spans = self.maps.resolve(guest, size, &mut used)?;
        let [span]: [Span; 1] = spans.try_into().map_err(|_| Error::DiscontiguousBinding)?;
        Ok(self.bound(guest, span, Owners::Run(used.into_values().collect())))
    }
    pub fn constant(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        self.preparation.constant(bytes)
    }
    pub fn prepare_shader_data(
        &self,
        len: usize,
        writable: bool,
        pool: Option<&crate::RecordingPool>,
        produce: impl FnOnce(u64) -> Result<Vec<u8>, Error> + Send + 'static,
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
}
impl Recorder<'_> {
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
        if !Arc::ptr_eq(self.ctx, &s.span.buffer.ctx) {
            return Err(Error::WrongDevice);
        }
        if write && !s.writable {
            return Err(Error::Invalid("write to immutable GPU data"));
        }
        if let Some(prepared) = &s.prepared
            && !self
                .prepared_uploads
                .iter()
                .any(|prior| Arc::ptr_eq(prior, prepared))
        {
            self.prepared_uploads.push(prepared.clone());
        }
        if !s.private_data {
            crate::program::note(
                self.physical,
                self.ops.len(),
                &s.span,
                read,
                write,
                overwrite,
            );
        }
        if let Some(origin) = &s.origin {
            for m in origin.owners.rows() {
                if origin.revision != self.revision && !m.current() {
                    return Err(Error::StaleMapping);
                }
                self.used.entry(m.start).or_insert_with(|| m.clone());
            }
            let va = origin.va + (s.span.offset - origin.offset);
            self.footprint
                .use_bytes(va, va + s.size(), read, write, overwrite);
        }
        Ok(())
    }
    pub fn copy_physical(
        &mut self,
        src: &PhysicalSlice,
        dst: &PhysicalSlice,
        size: u64,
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
        });
        Ok(())
    }
}
