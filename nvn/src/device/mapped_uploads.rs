//! CPU flushes have no independent GPU observer. Keep the exact immutable
//! transfers ahead of the next graphics enqueue, including unrelated waits.
use super::*;
use crate::PhysicalSlice;

#[derive(Default)]
pub(super) struct MappedUploads {
    copies: Vec<(PhysicalSlice, PhysicalSlice)>,
    bytes: u64,
    flushes: usize,
}

impl MappedUploads {
    pub fn is_empty(&self) -> bool {
        self.copies.is_empty()
    }

    pub fn admit(
        &mut self,
        ctx: &Arc<Context>,
        copies: &[(PhysicalSlice, PhysicalSlice)],
    ) -> Result<bool, Error> {
        // Bound storage retained while no consuming graphics work is ready.
        // These are not publication thresholds.
        const COPIES: usize = 256;
        const BYTES: u64 = 16 << 20;
        if copies.is_empty() || copies.len() > COPIES - self.copies.len() {
            return Ok(false);
        }
        let mut bytes = self.bytes;
        for (src, dst) in copies {
            if !dst.is_pool_slice() || src.upload_witness().is_none() {
                return Ok(false);
            }
            if !Arc::ptr_eq(ctx, &src.span.buffer.ctx) || !Arc::ptr_eq(ctx, &dst.span.buffer.ctx) {
                return Err(Error::WrongDevice);
            }
            if !dst.writable || src.size() != dst.size() || src.span.overlaps(&dst.span) {
                return Err(Error::Invalid("invalid mapped upload"));
            }
            if src.size() > BYTES - bytes {
                return Ok(false);
            }
            bytes += src.size();
        }
        self.copies.extend_from_slice(copies);
        self.flushes += 1;
        self.bytes = bytes;
        Ok(true)
    }

    pub fn encode_with(
        &self,
        preparation: &crate::Preparation,
        maps: &crate::map::Maps,
    ) -> Result<Option<Program>, Error> {
        if self.is_empty() {
            return Ok(None);
        }
        let mut owned = preparation.begin_recording();
        preparation.record_mapped(&mut owned, Some(maps), |r| {
            for (src, dst) in &self.copies {
                r.copy_physical(src, dst, src.size())?;
            }
            Ok(())
        })?;
        preparation.finish(owned).map(Some)
    }

    pub fn accepted(&mut self, batch: u64, commands: usize, alongside_body: bool) {
        platform::frame_trace::event(
            "nvn_mapped_upload_issue",
            format_args!(
                "batch={batch} flushes={} copies={} bytes={} commands={commands} alongside_body={alongside_body}",
                self.flushes,
                self.copies.len(),
                self.bytes,
            ),
        );
        self.copies.clear();
        self.bytes = 0;
        self.flushes = 0;
    }
}

impl Device {
    /// Admit CPU-owned bytes at the caller's flush cut. The destination is an
    /// allocation slice, never a revocable virtual mapping. Every graphics
    /// submit sees these copies before its own operations or wait edges.
    pub fn admit_mapped_uploads(
        &mut self,
        copies: &[(PhysicalSlice, PhysicalSlice)],
    ) -> Result<bool, Error> {
        self.timeline.check_alive()?;
        self.mapped_uploads.admit(&self.ctx, copies)
    }

    pub fn drain_mapped_uploads(&mut self) -> Result<(), Error> {
        if !self.mapped_uploads.is_empty() {
            self.enqueue_empty(&[])?;
        }
        Ok(())
    }
}
