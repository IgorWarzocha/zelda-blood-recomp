mod arena;
mod arguments;
mod dispatch;
pub(crate) use arguments::Arguments;
pub use arguments::{argument_probe_active, argument_probe_enabled};
pub(crate) use dispatch::DispatchSnapshot;
pub use dispatch::{DispatchCapture, DispatchTarget, dispatch_capture_active};
pub(crate) mod color;
mod fade;
mod pixels;
pub(crate) use arena::Arena;
pub(crate) use arena::Slice;
pub(crate) use fade::FadeRead;
pub use fade::{FadeValues, OperandWords, VertexInputs};
pub(crate) use pixels::PixelRead;
pub use pixels::{ImageSamples, PixelSummary};

use crate::{
    Error, PhysicalSlice, Submission,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use std::sync::Arc;

pub(crate) fn host_visibility(ctx: &Context, cmd: vk::CommandBuffer, span: &Span) {
    let release = [vk::BufferMemoryBarrier2::default()
        .buffer(span.buffer.handle)
        .offset(span.offset)
        .size(span.len)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ)];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(&release),
        )
    }
}

pub(crate) fn raw_visibility(ctx: &Context, cmd: vk::CommandBuffer) {
    // The accepted RADV graphics backend folds both forms into identical
    // stage and cache masks without inspecting buffer identities or offsets.
    // Exact host-read permission stays with the observer's receipt.
    let release = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ);
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&release)),
        )
    }
}

impl PhysicalSlice {
    pub fn has_raw_host_mapping(&self) -> bool {
        self.span.buffer.raw_host.is_some()
    }

    /// # Safety
    /// This exact range must have an accepted host visibility release and
    /// completed producer. Hold an owner that excludes intersecting GPU
    /// writes across the final alias/version check and mapped copy.
    pub unsafe fn copy_host_raw(&self, out: &mut [u8]) -> Result<(), Error> {
        let ptr = self
            .span
            .buffer
            .raw_host
            .ok_or(Error::Invalid("raw pool not mapped"))?;
        if out.len() as u64 != self.size() {
            return Err(Error::Invalid("direct raw copy size mismatch"));
        }
        // Exact producer completion and HOST release are caller obligations.
        // The readiness load can be WB while the coherent mapped payload is WC.
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        #[cfg(target_arch = "x86_64")]
        // SAFETY: SSE2 is baseline on x86_64.
        unsafe { std::arch::x86_64::_mm_lfence() };
        unsafe {
            copy_from_wc(
                (ptr as *const u8).add(self.span.offset as usize),
                out.as_mut_ptr(),
                out.len(),
            );
        }
        Ok(())
    }
}

/// Stream-read write-combining PCIe BAR memory via AVX2 VMOVNTDQA when
/// available, avoiding slow uncached scalar PCIe reads.
unsafe fn copy_from_wc(src: *const u8, dst: *mut u8, len: usize) {
    #[cfg(target_arch = "x86_64")]
    {
        if len >= 64 && std::arch::is_x86_feature_detected!("avx2") {
            unsafe { copy_from_wc_avx2(src, dst, len) };
            return;
        }
        if len >= 32 && std::arch::is_x86_feature_detected!("sse4.1") {
            unsafe { copy_from_wc_sse41(src, dst, len) };
            return;
        }
    }
    unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn copy_from_wc_avx2(mut src: *const u8, mut dst: *mut u8, mut len: usize) {
    use std::arch::x86_64::{__m256i, _mm256_storeu_si256, _mm256_stream_load_si256};
    let misalign = (src as usize) & 31;
    if misalign != 0 {
        let head = (32 - misalign).min(len);
        unsafe { std::ptr::copy_nonoverlapping(src, dst, head) };
        src = unsafe { src.add(head) };
        dst = unsafe { dst.add(head) };
        len -= head;
    }
    while len >= 128 {
        unsafe {
            let v0 = _mm256_stream_load_si256(src as *const __m256i);
            let v1 = _mm256_stream_load_si256(src.add(32) as *const __m256i);
            let v2 = _mm256_stream_load_si256(src.add(64) as *const __m256i);
            let v3 = _mm256_stream_load_si256(src.add(96) as *const __m256i);
            _mm256_storeu_si256(dst as *mut __m256i, v0);
            _mm256_storeu_si256(dst.add(32) as *mut __m256i, v1);
            _mm256_storeu_si256(dst.add(64) as *mut __m256i, v2);
            _mm256_storeu_si256(dst.add(96) as *mut __m256i, v3);
            src = src.add(128);
            dst = dst.add(128);
        }
        len -= 128;
    }
    while len >= 32 {
        unsafe {
            let v = _mm256_stream_load_si256(src as *const __m256i);
            _mm256_storeu_si256(dst as *mut __m256i, v);
            src = src.add(32);
            dst = dst.add(32);
        }
        len -= 32;
    }
    if len != 0 {
        unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn copy_from_wc_sse41(mut src: *const u8, mut dst: *mut u8, mut len: usize) {
    use std::arch::x86_64::{__m128i, _mm_storeu_si128, _mm_stream_load_si128};
    let misalign = (src as usize) & 15;
    if misalign != 0 {
        let head = (16 - misalign).min(len);
        unsafe { std::ptr::copy_nonoverlapping(src, dst, head) };
        src = unsafe { src.add(head) };
        dst = unsafe { dst.add(head) };
        len -= head;
    }
    while len >= 16 {
        unsafe {
            let v = _mm_stream_load_si128(src as *const __m128i);
            _mm_storeu_si128(dst as *mut __m128i, v);
            src = src.add(16);
            dst = dst.add(16);
        }
        len -= 16;
    }
    if len != 0 {
        unsafe { std::ptr::copy_nonoverlapping(src, dst, len) };
    }
}

/// Private staging and its producing submission travel together; no global device borrow to publish.
pub struct Readback {
    pub(crate) stage: Slice,
    pub(crate) ticket: Submission,
}

/// CPU ownership of one completed host-visible readback range. The arena
/// cannot reuse it until this view (and the GPU's recording) has retired.
pub struct PublishedReadback {
    stage: Slice,
}

impl PublishedReadback {
    pub fn bytes(&self) -> &[u8] {
        // Publication already verified this exact producer; this CPU loan
        // keeps the range from being assigned to any future writer.
        unsafe { self.stage.bytes_completed() }
    }
}

/// The command stream retains the arena loan, even if the CPU drops its
/// ticket before completion. Explicit diagnostic readbacks still own their
/// separate staging through their existing retained-present callback.
#[derive(Clone)]
pub(crate) enum Release {
    Leased(Slice),
    Diagnostic(Span),
    Arguments(Arc<Arguments>),
    Dispatch(Arc<DispatchSnapshot>),
}

impl Release {
    pub(crate) fn span(&self) -> &Span {
        match self {
            Self::Leased(slice) => slice.span(),
            Self::Diagnostic(span) => span,
            Self::Arguments(args) => &args.span,
            Self::Dispatch(snapshot) => &snapshot.span,
        }
    }
}

pub(crate) struct DiagnosticReadback {
    stage: Arc<Buffer>,
    data: std::ptr::NonNull<u8>,
}

impl DiagnosticReadback {
    pub(crate) fn map(stage: &Arc<Buffer>) -> Result<Self, Error> {
        Ok(Self {
            data: stage.map_readback()?,
            stage: stage.clone(),
        })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        // The exact readback completed, including its host-read barrier, and
        // the mapping and allocation both outlive the returned slice.
        unsafe { std::slice::from_raw_parts(self.data.as_ptr(), self.stage.size as usize) }
    }
}

impl Readback {
    pub fn receipt(&self) -> &Submission {
        &self.ticket
    }
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        Ok(self.publish()?.bytes().to_vec())
    }
    pub fn publish(self) -> Result<PublishedReadback, Error> {
        self.publish_timeout(u64::MAX)
    }

    pub fn publish_timeout(self, ns: u64) -> Result<PublishedReadback, Error> {
        if !self.ticket.wait_timeout(ns)? {
            return Err(ash::vk::Result::TIMEOUT.into());
        }
        Ok(PublishedReadback { stage: self.stage })
    }
}
