//! Resolve complete guest ranges before native recording. No mapped guest pointer survives compilation.
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
    map::{Epoch, Mapping, Maps},
};
use crate::{
    Surface,
    surface::{ImageCopy, Transfer},
};
use platform::fast_hash::{FastHashMap, FastHashSet};
use std::sync::Arc;
mod overlapping;
mod predicate_pieces;
pub(crate) use predicate_pieces::PredicatePieces;

#[derive(Clone, Copy)]
pub(crate) enum CopyOrigin {
    Guest,
    Uniform,
    Operand,
    Upload,
    Helper,
    /// Writes a fresh invocation's private indirect draw input.
    DrawOperand,
}

impl CopyOrigin {
    pub(crate) fn stat_index(self) -> usize {
        match self {
            Self::DrawOperand => Self::Operand as usize,
            other => other as usize,
        }
    }

    pub(crate) const NAMES: [&'static str; 5] = [
        "copy_guest",
        "copy_uniform",
        "copy_operand",
        "copy_upload",
        "copy_helper",
    ];
}

#[derive(Clone)]
pub(crate) enum Op {
    Compare(Arc<crate::predicate::Comparison>),
    EventSignal(Arc<crate::event::Signal>),
    Timestamp(crate::timestamp::Report),
    Scene(Arc<crate::scene::SceneOp>),
    TileTransfer(Arc<crate::tiling::Transfer>),
    Astc(Arc<crate::astc::Decode>),
    ReadBlocks(Arc<crate::astc::Read>),
    CopyImage(crate::texture_copy::ImageCopy),
    Regions(crate::region::TransferRegions),
    Clear(Arc<crate::clear::Clear>),
    ClearTexture(crate::clear::TextureClear),
    ColorMask(Arc<crate::color_clear::ColorMask>),
    StencilMask(Arc<crate::stencil_clear::StencilMask>),
    Launch(Arc<crate::execute::Launch>),
    SampleBoundary(crate::Samples, crate::samples::Boundary),
    SampleReport(crate::Samples, crate::timestamp::Report),
    SampleReduce(Vec<crate::samples::query::Query>),
    Copy {
        src: Span,
        dst: Span,
        origin: CopyOrigin,
    },
    CopyRegions(crate::resource_read::CopyRegions),
    Fill {
        dst: Span,
        word: u32,
    },
    Image(ImageCopy),
    InitializeImage(Surface),
    Barrier(crate::Barrier),
    HostRead(crate::readback::Release),
    /// Immutable execution scope. Byte ranges are optional lineage metadata;
    /// the original observer and producer still own visibility and lifetime.
    HostRaw(Box<[Span]>),
}

/// Direct-mapped inline cache of recently admitted `Arc<Mapping>` pointers in `used`.
/// Avoids hashing on consecutive identical mappings; cleared on detached rollback.
#[derive(Default)]
pub(crate) struct RecentMappings {
    ptrs: [usize; 16],
}

impl RecentMappings {
    #[inline]
    fn slot(ptr: usize) -> usize {
        (ptr.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (usize::BITS - 4)) as usize
    }

    #[inline]
    pub(crate) fn contains(&self, ptr: usize) -> bool {
        self.ptrs[Self::slot(ptr)] == ptr
    }

    #[inline]
    pub(crate) fn remember(&mut self, ptr: usize) {
        self.ptrs[Self::slot(ptr)] = ptr;
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.ptrs = [0; 16];
    }
}

/// Owned across guest SDK calls. Physical operands retain mapping incarnations
/// and can be appended without borrowing the live address map.
pub struct Recording {
    pub(crate) timestamp_count: u32,
    pub(crate) ctx: Arc<Context>,
    pub(crate) revision: u64,
    pub(crate) used: FastHashMap<u64, Arc<Mapping>>,
    pub(crate) recent_mappings: RecentMappings,
    pub(crate) ops: Vec<Op>,
    pub(crate) pending: Vec<crate::Pipeline>,
    pub(crate) poisoned: bool,
    pub(crate) footprint: crate::footprint::Footprint,
    pub(crate) physical: Vec<crate::program::Positioned>,
    pub(crate) uploads: Vec<Arc<crate::program::shader_data::Receipt>>,
    pub(crate) upload_ids: FastHashSet<usize>,
    pub(crate) journal: DetachedAccesses,
    pub(crate) predicate_pieces: PredicatePieces,
}

// Detached calls can fail after appending helper operations. Keep the
// already-recorded prefix intact without cloning its footprint or map tree.
#[derive(Default)]
pub(crate) struct DetachedAccesses {
    pub(crate) new_mappings: Vec<u64>,
    pub(crate) new_inputs: Vec<usize>,
    pub(crate) uses: Vec<LogicalUse>,
}

pub(crate) enum LogicalUse {
    Operand(u64, u64, bool, bool, bool),
    Group(Arc<crate::physical::InputGroup>),
}
impl Recording {
    /// Exact guest mappings consumed before this recording is sealed or
    /// parked on a pending executable. No live mapping-table loan is needed.
    pub fn mapping_witnesses(&self) -> impl Iterator<Item = crate::MapWitness> + '_ {
        self.used
            .values()
            .map(|mapping| crate::MapWitness(Arc::clone(mapping)))
    }

    pub fn native_commands(&self) -> usize {
        self.ops.len()
    }

    /// Check only executable dependencies seen pending during recording.
    /// A later failure must not overtake an earlier unresolved draw.
    pub fn pipelines_ready(&self) -> Result<bool, Error> {
        for pipeline in &self.pending {
            if pipeline.executable()?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A queue-wide memory dependency captures no guest mappings.
    pub fn barrier(&mut self) {
        self.barrier_scoped(crate::Barrier::global());
    }

    pub fn barrier_scoped(&mut self, barrier: crate::Barrier) {
        self.ops.push(Op::Barrier(barrier));
    }

    pub(crate) fn validate(&mut self, ctx: &Arc<Context>, epoch: &Epoch) -> Result<(), Error> {
        if !Arc::ptr_eq(ctx, &self.ctx) {
            return Err(Error::WrongDevice);
        }
        if self.poisoned {
            return Err(Error::Invalid("recording previously failed"));
        }
        // Capture the revision before inspecting its owners. A later unmap
        // cannot be mistaken for part of this validation at submission.
        let revision = epoch.revision();
        if self.revision != revision {
            if self.used.values().any(|m| !m.current()) || !self.predicate_pieces.mappings_current()
            {
                return Err(Error::StaleMapping);
            }
            self.revision = revision;
        }
        Ok(())
    }
}
pub struct Recorder<'a> {
    pub(crate) timestamp_ready: bool,
    pub(crate) timestamp_count: &'a mut u32,
    pub(crate) tiling: &'a crate::tiling::Cache,
    pub(crate) astc: &'a crate::astc::Decoder,
    pub(crate) uploads: &'a crate::upload_arena::Uploads,
    pub(crate) ctx: &'a Arc<Context>,
    pub(crate) maps: Option<&'a Maps>,
    pub(crate) used: &'a mut FastHashMap<u64, Arc<Mapping>>,
    pub(crate) recent_mappings: &'a mut RecentMappings,
    pub(crate) ops: &'a mut Vec<Op>,
    pub(crate) pending: &'a mut Vec<crate::Pipeline>,
    pub(crate) footprint: &'a mut crate::footprint::Footprint,
    pub(crate) physical: &'a mut Vec<crate::program::Positioned>,
    pub(crate) prepared_uploads: &'a mut Vec<Arc<crate::program::shader_data::Receipt>>,
    pub(crate) upload_ids: &'a mut FastHashSet<usize>,
    pub(crate) detached: Option<&'a mut DetachedAccesses>,
}
impl Recorder<'_> {
    fn resolve_access(
        &mut self,
        va: u64,
        n: u64,
        read: bool,
        write: bool,
        overwrite: bool,
    ) -> Result<Vec<Span>, Error> {
        let maps = self
            .maps
            .ok_or(Error::Invalid("guest address needs live NVN map"))?;
        let spans = maps.resolve(va, n, self.used)?;
        self.footprint
            .use_operand(va, va + n, read, write, overwrite);
        Ok(spans)
    }

    /// Capture literal bytes once. Reuse still executes the requested device copy.
    pub fn upload(&mut self, destination: u64, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let n = bytes.len() as u64;
        let dst = self.resolve_access(destination, n, false, true, true)?;
        let stage = self.uploads.capture(self.ctx, bytes)?;
        self.copy_spans(&[stage], &dst, CopyOrigin::Uniform);
        Ok(())
    }
    pub fn clear_buffer(&mut self, destination: u64, size: u64, word: u32) -> Result<(), Error> {
        if destination % 4 != 0 || size % 4 != 0 {
            return Err(Error::Invalid("unaligned clear"));
        }
        let spans = self.resolve_access(destination, size, false, true, true)?;
        if spans.iter().any(|s| s.offset % 4 != 0 || s.len % 4 != 0) {
            return Err(Error::Invalid("unaligned physical clear"));
        }
        for dst in spans {
            crate::program::note(self.physical, self.ops.len(), &dst, false, true, true);
            self.ops.push(Op::Fill { dst, word });
        }
        Ok(())
    }
    pub fn copy_buffer(&mut self, source: u64, destination: u64, size: u64) -> Result<(), Error> {
        if size == 0 {
            return Ok(());
        }
        let src = self.resolve_access(source, size, true, false, false)?;
        let dst = self.resolve_access(destination, size, false, true, true)?;
        if src.iter().any(|s| dst.iter().any(|d| s.overlaps(d))) {
            self.copy_overlapping(&src, &dst)?;
        } else {
            self.copy_spans(&src, &dst, CopyOrigin::Guest)
        }
        Ok(())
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
        if size == 0 {
            return Err(Error::Invalid(
                "packed copy requires one supported packed colour subresource",
            ));
        }
        let overwrite = transfer == Transfer::Read;
        let maps = self
            .maps
            .ok_or(Error::Invalid("guest address needs live NVN map"))?;
        let spans = maps.resolve(base, size, self.used)?;
        self.footprint
            .use_operand(base, base + size, !overwrite, overwrite, overwrite);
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
        if direct {
            crate::program::note(
                self.physical,
                self.ops.len(),
                &linear,
                !overwrite,
                overwrite,
                overwrite,
            );
        } else if !overwrite {
            self.copy_spans(&spans, std::slice::from_ref(&linear), CopyOrigin::Helper)
        }
        self.ops.push(Op::Image(ImageCopy {
            surface: image.clone(),
            buffer: linear.clone(),
            transfer,
        }));
        if !direct && overwrite {
            self.copy_spans(&[linear], &spans, CopyOrigin::Helper)
        }
        Ok(())
    }
    pub(crate) fn download(&mut self, source: u64, target: Span) -> Result<(), Error> {
        let src = self.resolve_access(source, target.len, true, false, false)?;
        self.copy_spans(&src, std::slice::from_ref(&target), CopyOrigin::Helper);
        Ok(())
    }
    fn copy_spans(&mut self, src: &[Span], dst: &[Span], origin: CopyOrigin) {
        let (mut i, mut j, mut a, mut b) = (0, 0, 0, 0);
        while i < src.len() {
            let n = (src[i].len - a).min(dst[j].len - b);
            let source = src[i].slice(a, n);
            let destination = dst[j].slice(b, n);
            crate::program::note(self.physical, self.ops.len(), &source, true, false, false);
            crate::program::note(
                self.physical,
                self.ops.len(),
                &destination,
                false,
                true,
                true,
            );
            self.ops.push(Op::Copy {
                src: source,
                dst: destination,
                origin,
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
