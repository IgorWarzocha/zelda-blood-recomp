//! Retained device addresses. A guest-derived address carries its original mapping incarnation.
use crate::{Device, Error, Pool, Recorder, allocation::Span, map::Mapping};
use std::{collections::BTreeMap, sync::Arc};
struct Origin {
    va: u64,
    offset: u64,
    revision: u64,
    rows: Vec<Arc<Mapping>>,
}
#[derive(Clone)]
pub struct PhysicalSlice {
    pub(crate) span: Span,
    origin: Option<Arc<Origin>>,
    pub(crate) writable: bool,
}
impl PhysicalSlice {
    pub(crate) fn private(span: Span, writable: bool) -> Self {
        Self {
            span,
            origin: None,
            writable,
        }
    }
    pub fn address(&self) -> u64 {
        self.span.buffer.address + self.span.offset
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
            writable: self.writable,
        })
    }
}
impl Pool {
    pub fn slice(&self, offset: u64, size: u64) -> Result<PhysicalSlice, Error> {
        if size == 0 || offset > self.size() || size > self.size() - offset {
            return Err(Error::Invalid("pool slice bounds"));
        }
        Ok(PhysicalSlice::private(
            Span {
                buffer: self.0.clone(),
                offset,
                len: size,
            },
            true,
        ))
    }
}
impl Device {
    pub fn binding_tail(&self, guest: u64) -> Result<PhysicalSlice, Error> {
        let (row, span) = self.maps.tail(guest)?;
        let origin = Arc::new(Origin {
            va: guest,
            offset: span.offset,
            revision: self.maps.revision,
            rows: vec![row],
        });
        Ok(PhysicalSlice {
            span,
            origin: Some(origin),
            writable: true,
        })
    }
    pub fn mapping_revision(&self) -> u64 {
        self.maps.revision
    }
    pub fn binding(&self, guest: u64, size: u64) -> Result<PhysicalSlice, Error> {
        let mut used = BTreeMap::new();
        let spans = self.maps.resolve(guest, size, &mut used)?;
        let [span]: [Span; 1] = spans
            .try_into()
            .map_err(|_| Error::Invalid("discontiguous BDA binding"))?;
        let origin = Arc::new(Origin {
            va: guest,
            offset: span.offset,
            revision: self.maps.revision,
            rows: used.into_values().collect(),
        });
        Ok(PhysicalSlice {
            span,
            origin: Some(origin),
            writable: true,
        })
    }
    pub fn constant(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            self.uploads.capture(self.context(), bytes)?,
            false,
        ))
    }
    pub fn private_data(&self, bytes: &[u8]) -> Result<PhysicalSlice, Error> {
        Ok(PhysicalSlice::private(
            self.uploads.capture(self.context(), bytes)?,
            true,
        ))
    }
    pub fn fault_address(&self) -> u64 {
        self.fault.address
    }
    pub fn begin_read_physical_ranges(
        &mut self,
        ranges: &[PhysicalSlice],
    ) -> Result<crate::Readback, Error> {
        let bytes = ranges.iter().try_fold(0u64, |n, s| {
            n.checked_add(s.size())
                .ok_or(Error::Invalid("physical read size overflow"))
        })?;
        let buffer = crate::allocation::Buffer::new(self.context(), bytes, true)?;
        let all = Span {
            buffer: buffer.clone(),
            offset: 0,
            len: bytes,
        };
        let list = self.compile(|r| {
            let mut offset = 0;
            for s in ranges {
                r.attach(s, true, false, false)?;
                r.ops.push(crate::commands::Op::Copy {
                    src: s.span.clone(),
                    dst: all.slice(offset, s.size()),
                });
                offset += s.size();
            }
            r.ops.push(crate::commands::Op::HostRead(all));
            Ok(())
        })?;
        Ok(crate::Readback {
            stage: buffer,
            ticket: self.submit(&[list])?,
        })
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
        if let Some(origin) = &s.origin {
            for m in &origin.rows {
                if origin.revision != self.maps.revision && !self.maps.current(m) {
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
