//! Immutable host recording facts, never additional admission or GPU work.
#![allow(dead_code)]
use super::*;
use crate::native::DeviceSession;
use shader::native as n;
mod binding_capture;
mod bindings;
pub(in crate::native) use binding_capture::BindingCapture;
pub(in crate::native::replay) use bindings::{Cache as BoundCache, Geometry as BoundGeometry};
mod driver;
use driver::DriverWords;
mod mappings;
pub(in crate::native::replay) use mappings::Mappings;

#[derive(Debug)]
pub(in crate::native::replay) struct Recording {
    pub command: Option<crate::native::provenance::Command>,
    pub replay_epoch: Option<crate::native::ReplayEpoch>,
    pub recorded: Option<vk::Recorded>,
}

#[derive(Debug)]
pub(in crate::native::replay) struct NativeContext {
    program_serial: u64,
    command: Option<crate::native::provenance::Command>,
    replay_epoch: Option<crate::native::ReplayEpoch>,
    recorded: Option<vk::Recorded>,
    state: Option<State>,
    local_size: [u32; 3],
    local_bytes: u32,
    shared_bytes: u32,
    launch: Option<Launch>,
    // Diagnosis is not permission or an executed verdict. The normal ticket
    // retains the original command, real launch identity and allocation cookie.
    evidence: Option<Box<Evidence>>,
}

#[derive(Debug)]
struct Evidence {
    driver_layout: n::DriverLayout,
    // Launch dimensions in bytes 4..16 are patched separately, possibly on GPU.
    driver_words_from_byte_16: DriverWords,
    omitted_driver_bytes: usize,
    bound: bindings::Observed,
    omitted_provenance: usize,
    root_words: Vec<u32>,
    admitted_spans: Vec<(n::MemorySpan, Option<u64>)>,
    omitted_spans: usize,
    root_receipts: Vec<crate::native::asynchronous::root_receipt::Receipt>,
    untraced_roots: usize,
    physical_uses: Vec<(u64, u64, u64, bool)>,
    omitted_uses: usize,
    launch: Option<LaunchEvidence>,
}

#[derive(Debug)]
struct State {
    buffer: u64,
    bytes: u64,
    physical_root: u64,
    fault_offset: u64,
    fault_bytes: u64,
    expected_cookie: u32,
    uniform3: Option<(u64, u64)>,
}

#[derive(Debug)]
struct Launch {
    // None for resident indirect dispatch: these are not GPU-observed counts.
    cpu_dispatch_groups: Option<[u32; 3]>,
    indirect_guest: Option<u64>,
    indirect_bytes: u64,
    indirect_gpu_buffer_offset: Option<(u64, u64)>,
}

#[derive(Debug, Default)]
struct LaunchEvidence {
    pool: Option<crate::native::virtual_pool::PoolInfo>,
    spans: Vec<crate::native::virtual_pool::Span>,
    provenance: Vec<crate::native::provenance::RangeFacts>,
    queued_authoritative_cpu_words: Option<[u32; 3]>,
    unavailable_facts: Vec<String>,
}

impl Check {
    pub(in crate::native::replay) fn native_launch(
        &mut self,
        executor: &Executor,
        runtime: &DeviceSession,
        groups: [u32; 3],
        indirect: Option<vk::graphics::IndirectBuffer>,
        guest: Option<u64>,
    ) -> Result<(), Error> {
        let context = self
            .native_context
            .as_mut()
            .and_then(Arc::get_mut)
            .ok_or(Error::Argument)?;
        context.launch = Some(Launch {
            cpu_dispatch_groups: indirect.is_none().then_some(groups),
            indirect_guest: guest,
            indirect_bytes: if guest.is_some() { 12 } else { 0 },
            indirect_gpu_buffer_offset: indirect.map(|args| (args.buffer, args.offset)),
        });
        let Some(evidence) = &mut context.evidence else {
            return Ok(());
        };
        let mut launch = LaunchEvidence::default();
        if let Some(address) = guest {
            match runtime.gpu_pool(address) {
                Ok(pool) => launch.pool = Some(pool),
                Err(error) => launch.unavailable_facts.push(format!("pool: {error:?}")),
            }
            match runtime.gpu_spans(address, 12) {
                Ok(spans) => {
                    for span in spans.into_iter().take(12) {
                        match runtime.resource_provenance(span) {
                            Ok(facts) => launch.provenance.push(facts),
                            Err(error) => launch
                                .unavailable_facts
                                .push(format!("provenance: {error:?}")),
                        }
                        launch.spans.push(span);
                    }
                }
                Err(error) => launch.unavailable_facts.push(format!("spans: {error:?}")),
            }
            match executor
                .queued_cpu_bytes::<12>(runtime, super::super::Range { address, size: 12 })
            {
                Ok(Some(bytes)) => {
                    launch.queued_authoritative_cpu_words = Some(std::array::from_fn(|i| {
                        u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
                    }));
                }
                Ok(None) => launch.unavailable_facts.push(
                    "GPU-owned or uncaptured argument bytes: actual GPU groups unknown".into(),
                ),
                Err(error) => launch.unavailable_facts.push(format!(
                    "queued CPU arguments unavailable (no wait): {error:?}"
                )),
            }
        }
        evidence.launch = Some(launch);
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct PendingFacts {
    program_serial: u64,
    command: Option<crate::native::provenance::Command>,
    replay_epoch: Option<crate::native::ReplayEpoch>,
    before_operation_recorded: Option<vk::Recorded>,
    local_size: [u32; 3],
    local_bytes: u32,
    shared_bytes: u32,
    compute_launch: Option<PendingLaunch>,
}

#[derive(Debug)]
struct PendingLaunch {
    cpu_dispatch_groups: Option<[u32; 3]>,
    indirect_guest: Option<u64>,
    indirect_gpu_buffer_offset: Option<(u64, u64)>,
    queued_authoritative_cpu_words: Option<[u32; 3]>,
    actual_gpu_indirect_groups_unknown: bool,
}

impl NativeContext {
    pub(super) fn capture_ranges(&self) -> Result<Vec<(&'static str, u64, u64)>, Error> {
        let evidence = self.evidence.as_ref().ok_or_else(|| {
            Error::Argument.context("selected storage fault has no prepared evidence")
        })?;
        let mut ranges = Vec::new();
        for (kind, label) in [("storage", "ssbo0"), ("uniform", "ubo3")] {
            if kind == "uniform" {
                let (physical, bytes) = self
                    .state
                    .as_ref()
                    .and_then(|state| state.uniform3)
                    .ok_or_else(|| {
                        Error::Unsupported(
                            "selected native fault input ubo3 has no prepared constant binding"
                                .into(),
                        )
                    })?;
                ranges.push((label, physical, bytes));
                continue;
            }
            let bound = evidence
                .bound
                .iter()
                .find(|bound| bound.kind == kind && bound.slot == 0)
                .ok_or_else(|| {
                    Error::Unsupported(format!("selected native fault input {label} is unbound"))
                })?;
            let span = evidence.admitted_spans.iter().map(|(span, _)| span).find(|span| {
                bound.guest_start >= span.guest
                    && bound.guest_end_exclusive.zip(span.guest.checked_add(span.bytes))
                        .is_some_and(|(end, span_end)| end <= span_end)
                    && span.access & n::ACCESS_READ != 0
            }).ok_or_else(|| Error::Unsupported(format!("selected native fault input {label} is not fully admitted; no live-memory recapture")))?;
            ranges.push((
                label,
                span.physical
                    .checked_add(bound.guest_start - span.guest)
                    .ok_or(Error::Argument)?,
                bound.bytes,
            ));
        }
        Ok(ranges)
    }

    pub(super) fn pending_facts(&self) -> PendingFacts {
        PendingFacts {
            program_serial: self.program_serial,
            command: self.command,
            replay_epoch: self.replay_epoch,
            before_operation_recorded: self.recorded,
            local_size: self.local_size,
            local_bytes: self.local_bytes,
            shared_bytes: self.shared_bytes,
            compute_launch: self.launch.as_ref().map(|launch| PendingLaunch {
                cpu_dispatch_groups: launch.cpu_dispatch_groups,
                indirect_guest: launch.indirect_guest,
                indirect_gpu_buffer_offset: launch.indirect_gpu_buffer_offset,
                queued_authoritative_cpu_words: self
                    .evidence
                    .as_ref()
                    .and_then(|evidence| evidence.launch.as_ref())
                    .and_then(|launch| launch.queued_authoritative_cpu_words),
                actual_gpu_indirect_groups_unknown: launch.indirect_gpu_buffer_offset.is_some(),
            }),
        }
    }

    pub(in crate::native::replay) fn cookie(buffer: u64) -> u32 {
        (buffer as u32 ^ (buffer >> 32) as u32 ^ 0x4e56_4e32).max(1)
    }

    pub(super) fn expected_cookie(&self) -> Option<u32> {
        self.state.as_ref().map(|state| state.expected_cookie)
    }

    pub(in crate::native::replay) fn detailed(&self) -> bool {
        self.evidence.is_some()
    }

    pub(in crate::native::replay) fn detail_requested(
        runtime: &DeviceSession,
        identity: [u8; 32],
        stage: n::Stage,
        capture_scalars: bool,
    ) -> Result<bool, Error> {
        static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let all = *ALL.get_or_init(|| {
            let all = std::env::var_os("ZELDA_NATIVE_FAULT_CONTEXT").is_some_and(|value| value == "1");
            eprintln!(
                "nvn: full native fault context all_stages={all} (ZELDA_NATIVE_FAULT_CONTEXT=1); explicit captures retain their required evidence; original latch, cookie and completion checks always active"
            );
            all
        });
        Ok(all
            || runtime.frame_dump.is_some()
            || capture_scalars
            || crate::native::asynchronous::root_receipt::selected(identity)
            || (stage == n::Stage::Compute && super::capture::selected(identity)?))
    }

    pub(in crate::native::replay) fn new(
        runtime: &DeviceSession,
        mappings: &mut Mappings,
        bank_bytes: &super::super::native_shader::BankBytes,
        program_serial: u64,
        info: n::ProgramInfo,
        uniforms: &[super::super::Range],
        storage: &[super::super::Range],
        recording: Recording,
        detailed: bool,
    ) -> Self {
        let evidence = detailed.then(|| {
            let geometry = bank_bytes.fault_geometry(runtime, mappings, info, uniforms, storage);
            let bound = bindings::Observed::new(runtime, geometry);
            Box::new(Evidence {
                driver_layout: info.driver,
                driver_words_from_byte_16: DriverWords::default(),
                omitted_driver_bytes: 0,
                omitted_provenance: bound.len().saturating_sub(4),
                bound,
                root_words: Vec::new(),
                admitted_spans: Vec::new(),
                omitted_spans: 0,
                root_receipts: Vec::new(),
                untraced_roots: 0,
                physical_uses: Vec::new(),
                omitted_uses: 0,
                launch: None,
            })
        });
        Self {
            program_serial,
            command: recording.command,
            replay_epoch: recording.replay_epoch,
            recorded: recording.recorded,
            state: None,
            local_size: info.local_size,
            local_bytes: info.local_bytes,
            shared_bytes: info.shared_bytes,
            launch: None,
            evidence,
        }
    }

    pub(in crate::native::replay) fn root_receipts(
        &mut self,
        roots: &[crate::native::asynchronous::NativeRoot],
    ) {
        let Some(evidence) = &mut self.evidence else {
            return;
        };
        if !roots.iter().any(|root| root.receipt.is_some()) {
            return;
        }
        evidence.untraced_roots = roots.iter().filter(|root| root.receipt.is_none()).count();
        evidence.root_receipts = roots
            .iter()
            .filter_map(|root| root.receipt.clone())
            .collect();
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::native::replay) fn allocation(
        &mut self,
        buffer: u64,
        bytes: u64,
        physical_root: u64,
        fault_offset: u64,
        root: &n::RootState,
        spans: &[n::MemorySpan],
        uses: &[vk::NativeBufferUse],
    ) {
        self.state = Some(State {
            buffer,
            bytes,
            physical_root,
            fault_offset,
            fault_bytes: bytes - fault_offset,
            expected_cookie: Self::cookie(buffer),
            uniform3: (root.constants[3].bytes != 0).then_some((
                root.constants[3].address,
                u64::from(root.constants[3].bytes),
            )),
        });
        let Some(evidence) = &mut self.evidence else {
            return;
        };
        evidence.root_words = root.words().to_vec();
        evidence.admitted_spans = spans
            .iter()
            .take(128)
            .map(|span| (*span, span.guest.checked_add(span.bytes)))
            .collect();
        evidence.omitted_spans = spans.len().saturating_sub(128);
        for receipt in &mut evidence.root_receipts {
            receipt.admitted = if let Some(pointer) = receipt.pointer {
                if receipt.width == 0 {
                    "unknown-width"
                } else if let Some(span) = spans.iter().find(|span| {
                    pointer >= span.guest
                        && pointer
                            .checked_add(u64::from(receipt.width))
                            .zip(span.guest.checked_add(span.bytes))
                            .is_some_and(|(end, span_end)| end <= span_end)
                        && span.access & receipt.access == receipt.access
                }) {
                    receipt.admitted_span =
                        Some((span.guest, span.physical, span.bytes, span.access));
                    "covered-by-final-span"
                } else {
                    "not-covered-by-final-span"
                }
            } else {
                "pointer-unavailable"
            };
        }
        evidence.physical_uses = uses
            .iter()
            .take(128)
            .map(|u| (u.buffer, u.offset, u.size, u.write))
            .collect();
        evidence.omitted_uses = uses.len().saturating_sub(128);
    }
}
