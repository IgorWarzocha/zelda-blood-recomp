//! Optional reflected roots are tested by the GPU, not declared executed by
//! preflight. A command with unavailable alternatives checks its real miss latch
//! before any outputs or completion callbacks can be published.
mod association;
mod capture;
mod ledger;
mod native;
mod scalars;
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
}
pub(in crate::native) type Recorded = Readback<vk::RecordedBufferReadback>;
pub(in crate::native) type Submitted = Readback<vk::BufferReadbackTicket>;

impl Recorded {
    pub(super) fn retained_bytes(&self) -> u64 {
        self.checks
            .iter()
            .map(|check| {
                check.fault_bytes()
                    + check
                        .capture
                        .as_ref()
                        .map_or(0, |inputs| inputs.bytes() * 2)
            })
            .sum()
    }
    pub(super) fn bind(self, batch: vk::SubmittedBatch) -> Result<Submitted, Error> {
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
        self.checks.len() as u64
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

impl Executor {
    pub(super) fn record_storage_fault_checks(
        &mut self,
        runtime: &Runtime,
        checks: &[Check],
    ) -> Result<(), Error> {
        if checks.is_empty() {
            return Ok(());
        }
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| {
            eprintln!("nvn: GPU fault latches use immutable per-command tickets; recording continues, physical verdicts gate canonical bytes/events/presentation and guest CPU admission");
        });
        for check in checks {
            if check.native_table {
                use std::sync::atomic::{AtomicU64, Ordering};
                static CHECKS: AtomicU64 = AtomicU64::new(0);
                let n = CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: native bindless queued_fault_checks={n}; immutable latches validated at real completion/CPU consumers, no placeholder descriptor miss is accepted"
                    );
                }
            }
        }
        if runtime.replay_recording {
            let operation = self.gpu.recorded();
            let mut checks = checks.to_vec();
            for check in &mut checks {
                check.pending = Some(Arc::new(Pending::new(check, operation)));
            }
            runtime
                .register_pending_sources(checks.iter().filter_map(|check| check.pending.as_ref()));
            let evidence = association::enabled()?;
            let requests: Vec<_> = checks
                .iter()
                .flat_map(|check| {
                    std::iter::once(vk::BufferReadback {
                        buffer: check.buffer,
                        offset: check.offset,
                        size: check.fault_bytes(),
                    })
                    .chain(check.capture.iter().flat_map(|inputs| inputs.requests()))
                })
                .collect();
            let mut cookies = Vec::new();
            if evidence {
                let mut request_index = 0;
                for check in &checks {
                    if check.direct_native {
                        let expected = check
                            .native_context
                            .as_ref()
                            .and_then(|context| context.expected_cookie())
                            .ok_or(Error::Argument)?;
                        cookies.push(vk::BufferReadbackCookie {
                            request_index,
                            byte_offset: 28,
                            expected,
                        });
                    }
                    request_index += check.range_count();
                }
            }
            let evidence_required = !cookies.is_empty();
            let ticket = if evidence_required {
                self.gpu
                    .record_buffer_readbacks_with_evidence(&requests, &cookies)
            } else {
                self.gpu.record_buffer_readbacks(&requests)
            }
            .map_err(Error::Renderer)?;
            runtime.record_fault_checks(checks.len() as u64)?;
            self.recorded_storage_faults.push(Readback {
                ticket,
                checks,
                evidence_required,
            });
        } else {
            // Explicit non-recording consumers keep their synchronous contract.
            runtime.wait_previous_fault_checks()?;
            for check in checks {
                let bytes = self
                    .gpu
                    .download_range(check.buffer, check.offset, check.fault_bytes())
                    .map_err(Error::Renderer)?;
                check.validate(&bytes)?;
            }
        }
        Ok(())
    }

    pub(super) fn validate_storage_faults(
        &mut self,
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        runtime.wait_previous_fault_checks()?;
        let mut count = 0;
        for check in &self.storage_faults {
            check.validate(completed)?;
            count += check.count();
        }
        if count != 0 {
            runtime.complete_fault_checks(runtime.active_replay_epoch()?, count)?;
        }
        self.storage_faults.clear();
        Ok(())
    }
}

impl Check {
    fn fault_bytes(&self) -> u64 {
        if self.native_scalar_capture {
            ((shader::native::FAULT_WORDS + shader::native::FAULT_CAPTURE_WORDS) * 4) as u64
        } else {
            FAULT_BYTES
        }
    }

    fn range_count(&self) -> usize {
        1 + self.capture.as_ref().map_or(0, |inputs| inputs.count())
    }

    fn validate_ranges(&self, ranges: &[&[u8]]) -> Result<(), Error> {
        let Some((latch, inputs)) = ranges.split_first() else {
            return Err(Error::Argument);
        };
        match self.validate(latch) {
            Err(error) => {
                let Some(capture) = &self.capture else {
                    return Err(error);
                };
                // A capture failure must never turn the original GPU fault
                // into success or publish this command's outputs.
                let saved = match capture.save_fault(&error, latch, inputs) {
                    Ok(path) => format!("same-dispatch GPU inputs saved to {}", path.display()),
                    Err(capture_error) => {
                        format!("same-dispatch GPU input capture INCOMPLETE: {capture_error:?}")
                    }
                };
                Err(error.context(saved))
            }
            Ok(()) => Ok(()),
        }
    }

    fn validate(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() != self.fault_bytes() as usize {
            return Err(Error::Argument);
        }
        let words: [u32; 8] = std::array::from_fn(|word| {
            u32::from_le_bytes(bytes[word * 4..word * 4 + 4].try_into().unwrap())
        });
        if self.direct_native {
            let expected_cookie = self
                .native_context
                .as_ref()
                .and_then(|context| context.expected_cookie());
            if expected_cookie != Some(words[7]) {
                return Err(Error::Unsupported(format!(
                    "native Ampere fault verdict allocation cookie mismatch: stage={:?} source={:?} expected={expected_cookie:#x?} observed={:#x} fault_words={words:#x?} immutable_native_context={:#x?}; command outputs/completion not published",
                    self.stage, self.key, words[7], self.native_context
                )));
            }
            if words[0] != 1 {
                return Err(Error::Unsupported("native Ampere fault verdict was not enabled; command outputs/completion not published".into()));
            }
            if words[1] != 0 {
                let address = u64::from(words[2]) | (u64::from(words[3]) << 32);
                let scalar_snapshot = self
                    .native_scalar_capture
                    .then(|| scalars::decode(&bytes[FAULT_BYTES as usize..]));
                if words[5] & shader::native::ACCESS_SAMPLER_WRAP != 0 {
                    let modes = words[5] >> shader::native::SAMPLER_WRAP_SHIFT;
                    let raw_wrap = [modes & 7, (modes >> 3) & 7, (modes >> 6) & 7];
                    return Err(Error::Unsupported(format!(
                        "executed native sampler wrap requires filter/offset lowering: stage={:?} source={:?} misses={} sampler_id={address:#x} raw_wrap={raw_wrap:?} native_site=+{:#x} access={:#x} fault_words={words:#x?} immutable_native_context={:#x?}; actual selected S/T/R modes, not a missing image; command outputs/completion not published",
                        self.stage, self.key, words[1], words[4], words[5], self.native_context
                    )));
                }
                return Err(Error::Unsupported(format!(
                    "executed native Ampere access has no coherent resource: stage={:?} source={:?} misses={} first_address={address:#x} native_site=+{:#x} access={:#x} bytes={} fault_words={words:#x?} first_fault_gpu_scalars={scalar_snapshot:#x?} immutable_native_context={:#x?}; command outputs/completion not published",
                    self.stage,
                    self.key,
                    words[1],
                    words[4],
                    words[5],
                    words[6],
                    self.native_context
                )));
            }
            return Ok(());
        }
        if words[2] != 0 && words[6] == 0x10000 {
            return Err(Error::Unsupported(format!(
                "executed native bindless lookup has no compatible registered descriptor: stage={:?} key={:?} misses={} handle={:#x} source_word={} guest_site=+{:#x} map_binding={}; command outputs/completion not published",
                self.stage, self.key, words[1], words[3], words[4], words[5], words[7]
            )));
        }
        if words[2] != 0 {
            let address = u64::from(words[3]) | u64::from(words[4]) << 32;
            return Err(Error::Unsupported(format!(
                "executed guarded GPU storage access has no available candidate: stage={:?} key={:?} misses={} first_address={address:#x} guest_site=+{:#x} instruction={} storage_kind={}; immutable_recording_context={:#x?}; root_words=None means not captured, candidate_size=0 means unsized, descriptor=(gpu,offset,bytes), support_words=[guest_lo,guest_hi,physical_lo,physical_hi]; command outputs/completion not published",
                self.stage, self.key, words[1], words[5], words[6], words[7], self.context
            )));
        }
        Ok(())
    }
}
