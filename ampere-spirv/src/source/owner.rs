//! A real source owner retains immutable decoding across cache eviction.
use super::*;
use crate::interface::{Artifact, Specialization};

#[derive(Clone)]
pub struct DecodedSource {
    // Keep the weak cache entry discoverable while any real source owns it.
    _entry: Arc<Entry>,
    prepared: Arc<Prepared>,
    control: Arc<[u8]>,
    code: Arc<[u8]>,
}

impl std::fmt::Debug for DecodedSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedSource")
            .field("program", &self.prepared.analysis.program)
            .finish_non_exhaustive()
    }
}

impl DecodedSource {
    /// Cache ownership only. Active Source borrowers can keep a decoded
    /// product alive beyond the recent cache's eviction.
    pub fn recent_cache_progress() -> impl std::fmt::Display {
        let cache = CACHE.lock().unwrap();
        format!(
            "decoded_recent={} decoded_bytes={} decoded_peak_bytes={} decoded_slots_limit={MAX_RECENT_SOURCES} decoded_bytes_limit={MAX_RECENT_BYTES} decoded_slot_evictions={} decoded_byte_evictions={} decoded_oversized={} decoded_cold={} decoded_inflight={} decoded_ready_hits={}",
            cache.recent.len(),
            cache.retained_bytes,
            cache.peak_bytes,
            cache.capacity_evictions,
            cache.byte_evictions,
            cache.oversized,
            cache.decodes,
            cache.joins,
            cache.ready_hits,
        )
    }

    /// The complete immutable byte pair owns one decoded program and analysis.
    /// Runtime resource values and paired task decoration never enter it.
    pub fn new(control: Arc<[u8]>, code: Arc<[u8]>) -> std::result::Result<Self, Error> {
        let entry = acquire(&control, &code)?;
        let prepared = entry.prepared.get().unwrap().as_ref().unwrap().clone();
        Ok(Self {
            _entry: entry,
            prepared,
            control,
            code,
        })
    }

    pub fn analysis(&self) -> Arc<Analysis> {
        Arc::clone(&self.prepared.analysis)
    }

    /// Charge the decoded product at the owner that pins it. Original input
    /// storage is charged separately by the source owner.
    pub fn retained_bytes(&self) -> usize {
        self._entry.retained_bytes()
    }

    /// Prove this exact image use is an ordinary normalised D2 sample at LOD 0.
    /// The byte offset belongs to decoded guest instructions, excluding any
    /// graphics header. Descriptor, sampler and handle-value facts stay with
    /// the caller; this proves neither the selected image nor its contents.
    pub fn normalized_base_sample(&self, usage: &crate::interface::ImageUse) -> bool {
        if !usage.instruction.is_multiple_of(16) {
            return false;
        }
        let Some(&word) = self
            .prepared
            .guest
            .words
            .get((usage.instruction / 16) as usize)
        else {
            return false;
        };
        crate::analysis::image_use(word, usage.instruction).as_ref() == Some(usage)
            && crate::texture::normalized_base_sample(word)
    }

    /// Reuse source facts while keeping task layout and specialization private
    /// to this compilation. Byte API validation and error ordering are shared.
    pub fn compile(
        &self,
        task: Option<(&[u8], &[u8])>,
        specialization: &Specialization,
    ) -> std::result::Result<Artifact, Error> {
        crate::compile_using(&self.control, &self.code, task, specialization, || {
            Ok(Arc::clone(&self.prepared))
        })
    }
}
