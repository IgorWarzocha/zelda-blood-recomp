//! A complete image export already produced an exact readonly buffer-source copy.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

impl Executor {
    pub(in crate::native::replay::textures) fn retain_exported_texture_source(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        backing: Span,
        stamp: Option<::memory::CpuWriteStamp>,
    ) -> Result<bool, Error> {
        // The caller proved full texel coverage and recorded the copy before
        // transferring dirtiness. Cut images and private captures stay ordinary.
        if self.audit.enabled() || runtime.frame_dump.is_some() {
            return Ok(false);
        }
        if backing.cpu_address.is_some() {
            let Some(stamp) = &stamp else {
                return Ok(false);
            };
            if !runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
            {
                return Ok(false);
            }
        }
        let buffer = self.pools.get(&backing.serial).ok_or(Error::Argument)?.id;
        // Observe only after every exact buffer writer and its inherited E/G
        // baseline exists. Retain the original CPU proof, never a fresh stamp
        // on an older image. Later readers recheck ordinary GPU-source gates.
        let mut proof = self.gpu_texture_source_proof(runtime, backing, buffer, stamp)?;
        proof.exported = true;
        self.install_gpu_texture_source(runtime, serial, proof)?;
        // No upload or image write occurred. Keep the image generation and its
        // existing bounded residency-cache entry; canonical authority is the
        // buffer producer, whose own physical completion still publishes it.
        static RETAINED: AtomicU64 = AtomicU64::new(0);
        static BYTES: AtomicU64 = AtomicU64::new(0);
        BYTES.fetch_add(backing.size, Relaxed);
        let count = RETAINED.fetch_add(1, Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: exported image source caches={count} eligible_backing_bytes={} texture={serial} bytes={}; complete copied texels, original CPU proof, post-transfer buffer lineage; existing image generation and bounded LRU, reuse never grants write authority or completion",
                BYTES.load(Relaxed),
                backing.size,
            );
        }
        Ok(true)
    }
}

pub(super) fn reused(serial: u64, bytes: u64) {
    static REUSED: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    BYTES.fetch_add(bytes, Relaxed);
    let count = REUSED.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: exported image source reuse proofs={count} eligible_backing_bytes={} texture={serial} bytes={bytes}; fresh mapping/native/copy/CPU and image-owner gates passed, buffer-to-image conversion unnecessary; proof queries are not displayed frames",
            BYTES.load(Relaxed),
        );
    }
}
