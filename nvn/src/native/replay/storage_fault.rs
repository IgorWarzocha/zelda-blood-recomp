//! Optional reflected roots are tested by the GPU, not declared executed by
//! preflight. A command with unavailable alternatives checks its real miss latch
//! before any outputs or completion callbacks can be published.
mod association;
mod capture;
mod ledger;
mod native;
mod recording;
mod scalars;
mod scene;
mod validation;
pub(super) use ledger::GraphicsLaunch;
pub(in crate::native) use ledger::{Pending, PendingSources};
pub(super) use native::NativeContext;
pub(super) use scalars::capture_source_from_env;

use super::{Error, Executor, Runtime};
use shader::{CacheKey, Resource, Stage, TranslatedShader};
use std::sync::Arc;

pub(super) const ADDRESS_BYTES: usize = 8 * 48 * 16;
pub(super) const SUPPORT_BYTES: usize = ADDRESS_BYTES + 8 * 16;
const FAULT_BYTES: u64 = 32;

/// Recording-time facts only: inspecting a later live binding could diagnose a
/// different command. No extra GPU read, memory materialization or wait here.
pub(super) struct Context {
    alignment: u32,
    support_binding: Option<(u64, u64, u64)>,
    candidates: Vec<CandidateFacts>,
    omitted_candidates: usize,
    omitted_provenance: usize,
}

struct CandidateFacts {
    binding: u16,
    slot: i16,
    flags: u8,
    cbuf_slot: i8,
    root_byte_offset: usize,
    pointer_path: Vec<u32>,
    available: bool,
    candidate_address: u64,
    candidate_size: u64,
    pool: Option<super::super::virtual_pool::PoolInfo>,
    first_span: Option<super::super::virtual_pool::Span>,
    root_words: Option<[u32; 4]>,
    root_byte_count: u8,
    descriptor: Option<(u64, u64, u64)>,
    source: Option<&'static str>,
    writable_alias: Option<(&'static str, u64)>,
    support_words: [u32; 4],
    validity_word: u32,
    producer_provenance: Option<crate::native::provenance::RangeFacts>,
    provenance_error: Option<String>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageContext")
            .field("alignment", &self.alignment)
            .field("support_binding", &self.support_binding)
            .field("candidates", &self.candidates)
            .field("omitted_candidates", &self.omitted_candidates)
            .field("omitted_provenance", &self.omitted_provenance)
            .finish()
    }
}

impl std::fmt::Debug for CandidateFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Candidate")
            .field("binding", &self.binding)
            .field("slot", &self.slot)
            .field("flags", &self.flags)
            .field("cbuf_slot", &self.cbuf_slot)
            .field("root_byte_offset", &self.root_byte_offset)
            .field("pointer_path", &self.pointer_path)
            .field("available", &self.available)
            .field("candidate_address", &self.candidate_address)
            .field("candidate_size", &self.candidate_size)
            .field("pool", &self.pool)
            .field("first_span", &self.first_span)
            .field("root_words", &self.root_words)
            .field("root_byte_count", &self.root_byte_count)
            .field("descriptor", &self.descriptor)
            .field("source", &self.source)
            .field("writable_alias", &self.writable_alias)
            .field("support_words", &self.support_words)
            .field("validity_word", &self.validity_word)
            .field("producer_provenance", &self.producer_provenance)
            .field("provenance_error", &self.provenance_error)
            .finish()
    }
}

impl Context {
    pub(super) fn new(alignment: u32) -> Self {
        Self {
            alignment,
            support_binding: None,
            candidates: Vec::new(),
            omitted_candidates: 0,
            omitted_provenance: 0,
        }
    }

    pub(super) fn candidate(
        &mut self,
        runtime: &Runtime,
        resource: &Resource,
        candidate: super::storage::Candidate,
    ) {
        // The shader support ABI has 48 slots. Keep any overflow visible rather
        // than retaining unbounded diagnostics or changing command admission.
        if self.candidates.len() == 48 {
            self.omitted_candidates += 1;
            return;
        }
        let (available, address, size) = match candidate {
            super::storage::Candidate::Available(range) => (true, range.address, range.size),
            super::storage::Candidate::Unavailable { address, size } => (false, address, size),
        };
        self.candidates.push(CandidateFacts {
            binding: resource.binding,
            slot: resource.slot,
            flags: resource.flags,
            cbuf_slot: resource.cbuf_slot,
            root_byte_offset: usize::from(resource.handle) * 4,
            pointer_path: resource.pointer_offsets.clone(),
            available,
            candidate_address: address,
            candidate_size: size,
            pool: (address != 0)
                .then(|| runtime.gpu_pool(address).ok())
                .flatten(),
            first_span: (address != 0)
                .then(|| runtime.gpu_contiguous(address).ok())
                .flatten(),
            root_words: None,
            root_byte_count: 0,
            descriptor: None,
            source: None,
            writable_alias: None,
            support_words: [0; 4],
            validity_word: 0,
            producer_provenance: None,
            provenance_error: None,
        });
    }

    /// Copy only pointer/typed-descriptor bytes from the exact bank being
    /// uploaded. None means not captured, never an assumed zero GPU uniform.
    pub(super) fn bank(&mut self, slot: i8, bytes: &[u8]) {
        for candidate in &mut self.candidates {
            if candidate.cbuf_slot != slot {
                continue;
            }
            let Some(bytes) = bytes.get(candidate.root_byte_offset..) else {
                continue;
            };
            let count = bytes.len().min(16) / 4;
            let mut words = [0; 4];
            for (word, bytes) in words.iter_mut().zip(bytes.chunks_exact(4).take(count)) {
                *word = u32::from_le_bytes(bytes.try_into().unwrap());
            }
            candidate.root_words = Some(words);
            candidate.root_byte_count = (count * 4) as u8;
        }
    }

    pub(super) fn descriptor(&mut self, binding: u16, range: (u64, u64, u64)) {
        for candidate in &mut self.candidates {
            if candidate.binding == binding {
                candidate.descriptor = Some(range);
            }
        }
    }

    pub(super) fn producers(&mut self, runtime: &Runtime) {
        self.omitted_provenance = self.candidates.len().saturating_sub(2);
        for candidate in self.candidates.iter_mut().take(2) {
            let Some(mut span) = candidate.first_span else {
                continue;
            };
            if candidate.candidate_size != 0 {
                span.size = span.size.min(candidate.candidate_size);
            }
            match runtime.resource_provenance(span) {
                Ok(facts) => candidate.producer_provenance = Some(facts),
                Err(error) => candidate.provenance_error = Some(format!("{error:?}")),
            }
        }
    }

    /// The actual descriptor-selection branch, retained with this command's
    /// verdict. Alias facts name a reflected binding or a resolved texture
    /// serial, not a claim that the guest executed that alternative.
    pub(super) fn source(
        &mut self,
        binding: u16,
        source: &'static str,
        writable_alias: Option<(&'static str, u64)>,
    ) {
        for candidate in &mut self.candidates {
            if candidate.binding == binding {
                candidate.source = Some(source);
                candidate.writable_alias = writable_alias;
            }
        }
    }
}

pub(super) fn is_buffer(resource: &Resource) -> bool {
    resource.flags == (shader::SSBO_FAULT_BUFFER | shader::SSBO_WRITTEN)
        && resource.slot == -2
        && resource.cbuf_slot == -1
        && resource.handle == 0
        && resource.count == 1
        && resource.pointer_offsets.is_empty()
}

#[derive(Clone)]
pub(super) struct Check {
    buffer: u64,
    offset: u64,
    stage: Stage,
    key: CacheKey,
    native_table: bool,
    direct_native: bool,
    native_scalar_capture: bool,
    native_context: Option<Arc<NativeContext>>,
    context: Option<Arc<Context>>,
    capture: Option<Arc<capture::Inputs>>,
    graphics_launch: Option<Arc<GraphicsLaunch>>,
    pending: Option<Arc<Pending>>,
}

pub(in crate::native) struct Readback<T> {
    ticket: T,
    checks: Vec<Check>,
    evidence_required: bool,
    scene_receipt: Option<vk::SealedBatch>,
}
pub(in crate::native) type Recorded = Readback<vk::RecordedBufferReadback>;
pub(in crate::native) type Submitted = Readback<vk::BufferReadbackTicket>;

impl Recorded {
    pub(super) fn needs_parent_receipt(&self) -> bool {
        self.scene_receipt.is_none()
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        u64::from(self.scene_receipt.is_some()) * 4
            + self
                .checks
                .iter()
                .map(|check| {
                    check.fault_bytes()
                        + check
                            .capture
                            .as_ref()
                            .map_or(0, |inputs| inputs.bytes() * 2)
                })
                .sum::<u64>()
    }
    pub(super) fn bind(self, batch: Option<vk::SubmittedBatch>) -> Result<Submitted, Error> {
        let batch = match &self.scene_receipt {
            Some(receipt) => receipt.submitted().map_err(Error::Renderer)?,
            None => batch.ok_or(Error::Argument)?,
        };
        let ticket = batch
            .bind_buffer_readback(self.ticket)
            .map_err(Error::Renderer)?;
        for pending in self
            .checks
            .iter()
            .filter_map(|check| check.pending.as_ref())
        {
            pending.bind(batch)?;
        }
        Ok(Readback {
            ticket,
            checks: self.checks,
            evidence_required: self.evidence_required,
            scene_receipt: self.scene_receipt,
        })
    }
}

impl Submitted {
    pub(in crate::native) fn pending_native_contexts(batches: &[Self], error: Error) -> Error {
        let count = batches
            .iter()
            .map(|batch| batch.checks.len())
            .sum::<usize>();
        let contexts: Vec<_> = batches
            .iter()
            .rev()
            .flat_map(|batch| batch.checks.iter().rev())
            .take(2)
            .map(|check| (check.stage, check.key, &check.native_context))
            .collect();
        error.context(format!("hardware proof failed; latest immutable pending verdicts (not established faulting commands)={contexts:#x?}; omitted_checks={}; no GPU verdict bytes inspected or canonical results published", count.saturating_sub(2)))
    }

    pub(in crate::native) fn count(&self) -> u64 {
        self.checks.len() as u64 + u64::from(self.scene_receipt.is_some())
    }
    pub(in crate::native) fn submitted(&self) -> vk::Submitted {
        self.ticket.submitted()
    }
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.ticket.retained_bytes()
            + self
                .checks
                .iter()
                .filter_map(|check| check.capture.as_ref())
                .map(|inputs| inputs.bytes())
                .sum::<u64>()
    }
    pub(in crate::native) fn validate(&self, completed: &vk::Completed) -> Result<(), Error> {
        let result = self
            .ticket
            .with_ranges(completed, |ranges| {
                if self.scene_receipt.is_some() {
                    return scene::validate(ranges);
                }
                if ranges.len() != self.checks.iter().map(Check::range_count).sum::<usize>() {
                    return Err(Error::Argument);
                }
                let mut offset = 0;
                for check in &self.checks {
                    let end = offset + check.range_count();
                    check.validate_ranges(&ranges[offset..end])?;
                    offset = end;
                }
                Ok(())
            })
            .map_err(Error::Renderer)
            .and_then(|result| result);
        association::validate(&self.ticket, completed, self.evidence_required, result)?;
        for pending in self
            .checks
            .iter()
            .filter_map(|check| check.pending.as_ref())
        {
            pending.complete();
        }
        Ok(())
    }
}

pub(super) fn buffer(required: bool) -> Vec<u8> {
    let mut bytes = vec![0; if required { FAULT_BYTES as usize } else { 16 }];
    bytes[0] = u8::from(required);
    bytes
}

pub(super) fn check(
    buffer: u64,
    shader: &TranslatedShader,
    mut context: Context,
    addresses: &[u8],
    support_binding: (u64, u64, u64),
) -> Check {
    let stage = super::descriptors::nvn_stage(shader.stage);
    context.support_binding = Some(support_binding);
    for candidate in &mut context.candidates {
        if let Ok(slot @ 0..48) = usize::try_from(candidate.slot) {
            let at = (stage * 48 + slot) * 16;
            for (i, word) in candidate.support_words.iter_mut().enumerate() {
                *word =
                    u32::from_le_bytes(addresses[at + i * 4..at + i * 4 + 4].try_into().unwrap());
            }
            let at = ADDRESS_BYTES + stage * 16 + slot / 32 * 4;
            candidate.validity_word = u32::from_le_bytes(addresses[at..at + 4].try_into().unwrap());
        }
    }
    Check {
        buffer,
        offset: 0,
        stage: shader.stage,
        key: shader.cache_key,
        native_table: shader.textures.iter().any(|r| r.native_table == 1),
        direct_native: false,
        native_scalar_capture: false,
        native_context: None,
        context: (!context.candidates.is_empty()).then(|| Arc::new(context)),
        capture: None,
        graphics_launch: None,
        pending: None,
    }
}

pub(super) fn native_check(
    buffer: u64,
    offset: u64,
    stage: Stage,
    identity: [u8; 32],
    context: NativeContext,
    capture_scalars: bool,
) -> Check {
    Check {
        buffer,
        offset,
        stage,
        key: identity.into(),
        native_table: false,
        direct_native: true,
        native_scalar_capture: capture_scalars,
        native_context: Some(Arc::new(context)),
        context: None,
        capture: None,
        graphics_launch: None,
        pending: None,
    }
}
