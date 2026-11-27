//! A real source owner retains immutable decoding across cache eviction.
use super::*;
use crate::interface::{Artifact, Specialization};

/// Original immutable inputs and their exact pair identity. Task decoration
/// and per-borrower analysis cells belong to the shader runtime, not the bytes.
pub struct SourceBytes {
    data: Box<[u8]>,
    control_len: usize,
    key: OnceLock<Key>,
}

impl std::fmt::Debug for SourceBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceBytes")
            .field("control_bytes", &self.control_len)
            .field("code_bytes", &self.code().len())
            .finish_non_exhaustive()
    }
}

impl SourceBytes {
    pub fn new(control: &[u8], code: &[u8]) -> Self {
        let mut data = Vec::with_capacity(control.len() + code.len());
        data.extend_from_slice(control);
        data.extend_from_slice(code);
        Self {
            data: data.into_boxed_slice(),
            control_len: control.len(),
            key: OnceLock::new(),
        }
    }

    pub fn control(&self) -> &[u8] {
        &self.data[..self.control_len]
    }

    pub fn code(&self) -> &[u8] {
        &self.data[self.control_len..]
    }

    pub fn decode(self: &Arc<Self>) -> std::result::Result<DecodedSource, Error> {
        let (control, code) = self.data.split_at(self.control_len);
        let key = *self.key.get_or_init(|| key(control, code));
        let entry = acquire(key, control, code)?;
        let prepared = entry.prepared.get().unwrap().as_ref().unwrap().clone();
        Ok(DecodedSource {
            entry,
            prepared,
            bytes: self.clone(),
        })
    }
}

#[derive(Clone)]
pub struct DecodedSource {
    // Keep the weak cache entry discoverable while any real source owns it.
    entry: Arc<Entry>,
    prepared: Arc<Prepared>,
    bytes: Arc<SourceBytes>,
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
            "decoded_recent={} decoded_charged_bytes={} decoded_peak_charged_bytes={} decoded_charge_limit={MAX_RECENT_BYTES} decoded_byte_evictions={} decoded_oversized={} decoded_cold={} decoded_inflight={} decoded_ready_hits={} decoded_dead_weak_reopens={}",
            cache.recent.len(),
            cache.retained_bytes,
            cache.peak_bytes,
            cache.byte_evictions,
            cache.oversized,
            cache.decodes,
            cache.joins,
            cache.ready_hits,
            cache.dead_weak_reopens,
        )
    }

    pub fn analysis(&self) -> Arc<Analysis> {
        Arc::clone(&self.prepared.analysis)
    }

    /// Charge the decoded product at the owner that pins it. Original input
    /// storage is charged separately by the source owner.
    pub fn retained_bytes(&self) -> usize {
        self.entry.retained_bytes()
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
        crate::compile_using(
            self.bytes.control(),
            self.bytes.code(),
            task,
            specialization,
            || Ok(Arc::clone(&self.prepared)),
        )
    }
}
