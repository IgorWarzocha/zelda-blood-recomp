//! Resolve complete guest ranges before native recording. No mapped guest pointer survives compilation.
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
    map::{Mapping, Maps},
};
use crate::{
    Surface,
    surface::{ImageCopy, Transfer},
};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) enum Op {
    Copy { src: Span, dst: Span },
    Fill { dst: Span, word: u32 },
    Image(ImageCopy),
    Barrier,
    HostRead(Span),
}

/// Build one immutable list; erring out discards the whole unsubmitted recording.
pub struct Recorder<'a> {
    pub(crate) ctx: &'a Arc<Context>,
    pub(crate) maps: &'a Maps,
    pub(crate) used: BTreeMap<u64, Arc<Mapping>>,
    pub(crate) ops: Vec<Op>,
}
impl Recorder<'_> {
    fn resolve(&mut self, va: u64, n: u64) -> Result<Vec<Span>, Error> {
        self.maps.resolve(va, n, &mut self.used)
    }

    /// Capture literal bytes once. Reuse still executes the requested device copy.
    pub fn upload(&mut self, destination: u64, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let n = bytes.len() as u64;
        let dst = self.resolve(destination, n)?;
        let stage = Span {
            buffer: Buffer::upload(self.ctx, bytes)?,
            offset: 0,
            len: n,
        };
        self.copy_spans(&[stage], &dst);
        Ok(())
    }
    pub fn clear_buffer(&mut self, destination: u64, size: u64, word: u32) -> Result<(), Error> {
        if destination % 4 != 0 || size % 4 != 0 {
            return Err(Error::Invalid("unaligned clear"));
        }
        let spans = self.resolve(destination, size)?;
        if spans.iter().any(|s| s.offset % 4 != 0 || s.len % 4 != 0) {
            return Err(Error::Invalid("unaligned physical clear"));
        }
        self.ops
            .extend(spans.into_iter().map(|dst| Op::Fill { dst, word }));
        Ok(())
    }
    pub fn copy_buffer(&mut self, source: u64, destination: u64, size: u64) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let src = self.resolve(source, size)?;
        let dst = self.resolve(destination, size)?;
        if src.iter().any(|s| dst.iter().any(|d| s.overlaps(d))) {
            // A later mapped piece can alias an earlier one. Snapshot all source
            // bytes before the first write, on the device rather than through RAM.
            let scratch = Span {
                buffer: Buffer::new(self.ctx, size, false)?,
                offset: 0,
                len: size,
            };
            self.copy_spans(&src, std::slice::from_ref(&scratch));
            self.copy_spans(&[scratch], &dst);
        } else {
            self.copy_spans(&src, &dst)
        }
        Ok(())
    }
    pub fn barrier(&mut self) {
        self.ops.push(Op::Barrier)
    }
    pub fn write_surface(&mut self, source: u64, destination: &Surface) -> Result<(), Error> {
        self.image_copy(source, destination, Transfer::Write)
    }
    pub fn read_surface(&mut self, source: &Surface, destination: u64) -> Result<(), Error> {
        self.image_copy(destination, source, Transfer::Read)
    }
    pub(crate) fn image_copy(
        &mut self,
        base: u64,
        image: &Surface,
        transfer: Transfer,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.ctx, &image.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let size = image.0.bytes;
        let spans = self.resolve(base, size)?;
        let direct = spans.len() == 1 && spans[0].offset % 4 == 0;
        let linear = if direct {
            spans[0].clone()
        } else {
            Span {
                buffer: Buffer::new(self.ctx, size, false)?,
                offset: 0,
                len: size,
            }
        };
        if !direct && transfer != Transfer::Read {
            self.copy_spans(&spans, std::slice::from_ref(&linear))
        }
        self.ops.push(Op::Image(ImageCopy {
            surface: image.clone(),
            buffer: linear.clone(),
            transfer,
        }));
        if !direct && transfer == Transfer::Read {
            self.copy_spans(&[linear], &spans)
        }
        Ok(())
    }
    pub(crate) fn download(&mut self, source: u64, out: Arc<Buffer>) -> Result<(), Error> {
        let src = self.resolve(source, out.size)?;
        let target = Span {
            len: out.size,
            buffer: out,
            offset: 0,
        };
        self.copy_spans(&src, std::slice::from_ref(&target));
        self.ops.push(Op::HostRead(target));
        Ok(())
    }
    fn copy_spans(&mut self, src: &[Span], dst: &[Span]) {
        let (mut i, mut j, mut a, mut b) = (0, 0, 0, 0);
        while i < src.len() {
            let n = (src[i].len - a).min(dst[j].len - b);
            self.ops.push(Op::Copy {
                src: src[i].slice(a, n),
                dst: dst[j].slice(b, n),
            });
            a += n;
            b += n;
            if a == src[i].len {
                i += 1;
                a = 0
            }
            if b == dst[j].len {
                j += 1;
                b = 0
            }
        }
        debug_assert_eq!(j, dst.len());
    }
}
