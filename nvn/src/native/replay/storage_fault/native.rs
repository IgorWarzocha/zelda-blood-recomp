//! Immutable host recording facts, never additional admission or GPU work.
#![allow(dead_code)]
use super::*;
use shader::native as n;

#[derive(Debug)]
pub(in crate::native::replay) struct NativeContext {
    program_serial: u64,
    command: Option<crate::native::provenance::Command>,
    replay_epoch: Option<crate::native::ReplayEpoch>,
    recorded: Option<vk::Recorded>,
    driver_layout: n::DriverLayout,
    // Launch dimensions in bytes 4..16 are patched separately, possibly on GPU.
    driver_words_from_byte_16: Vec<u32>,
    omitted_driver_bytes: usize,
    bound: Vec<Bound>,
    omitted_provenance: usize,
    state: Option<State>,
    admitted_spans: Vec<(n::MemorySpan, Option<u64>)>,
    omitted_spans: usize,
    physical_uses: Vec<(u64, u64, u64, bool)>,
    omitted_uses: usize,
}

#[derive(Debug)]
struct Bound {
    kind: &'static str,
    slot: usize,
    driver_byte: u32,
    guest_start: u64,
    guest_end_exclusive: Option<u64>,
    bytes: u64,
    pool: Option<crate::native::virtual_pool::PoolInfo>,
    first_span: Option<crate::native::virtual_pool::Span>,
    provenance: Option<crate::native::provenance::RangeFacts>,
    provenance_error: Option<String>,
}

#[derive(Debug)]
struct State {
    buffer: u64,
    bytes: u64,
    physical_root: u64,
    fault_offset: u64,
    fault_bytes: u64,
    expected_cookie: u32,
    root_words: Vec<u32>,
}

impl NativeContext {
    pub(in crate::native::replay) fn cookie(buffer: u64) -> u32 {
        (buffer as u32 ^ (buffer >> 32) as u32 ^ 0x4e56_4e32).max(1)
    }

    pub(super) fn expected_cookie(&self) -> Option<u32> {
        self.state.as_ref().map(|state| state.expected_cookie)
    }

    pub(in crate::native::replay) fn new(
        runtime: &Runtime,
        program_serial: u64,
        info: n::ProgramInfo,
        uniforms: &[super::super::Range],
        storage: &[super::super::Range],
        producer: Arc<crate::native::provenance::Producer>,
    ) -> Self {
        let mut bound = Vec::new();
        let mut omitted_provenance = 0;
        for (kind, start, ranges) in [
            ("uniform", info.driver.root_end(), uniforms),
            ("storage", info.driver.storage_start(), storage),
        ] {
            for (slot, range) in ranges.iter().enumerate() {
                if range.address == 0 || range.size == 0 {
                    continue;
                }
                let pool = runtime.gpu_pool(range.address).ok();
                let first_span = runtime.gpu_contiguous(range.address).ok();
                let mut provenance = None;
                let mut provenance_error = None;
                if bound.len() < 4 {
                    if let Some(mut span) = first_span {
                        span.size = span.size.min(range.size);
                        match runtime.resource_provenance(span) {
                            Ok(facts) => provenance = Some(facts),
                            Err(error) => provenance_error = Some(format!("{error:?}")),
                        }
                    }
                } else {
                    omitted_provenance += 1;
                }
                bound.push(Bound {
                    kind,
                    slot,
                    driver_byte: start + slot as u32 * 16,
                    guest_start: range.address,
                    guest_end_exclusive: range.address.checked_add(range.size),
                    bytes: range.size,
                    pool,
                    first_span,
                    provenance,
                    provenance_error,
                });
            }
        }
        Self {
            program_serial,
            command: producer.command,
            replay_epoch: producer.epoch,
            recorded: producer.recorded,
            driver_layout: info.driver,
            driver_words_from_byte_16: Vec::new(),
            omitted_driver_bytes: 0,
            bound,
            omitted_provenance,
            state: None,
            admitted_spans: Vec::new(),
            omitted_spans: 0,
            physical_uses: Vec::new(),
            omitted_uses: 0,
        }
    }

    pub(in crate::native::replay) fn driver(&mut self, bytes: &[u8]) {
        self.driver_words_from_byte_16 = bytes
            .get(16..bytes.len().min(0x1000))
            .unwrap_or_default()
            .chunks_exact(4)
            .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
            .collect();
        self.omitted_driver_bytes = bytes.len().saturating_sub(0x1000);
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
            root_words: root.words().to_vec(),
        });
        self.admitted_spans = spans
            .iter()
            .take(128)
            .map(|span| (*span, span.guest.checked_add(span.bytes)))
            .collect();
        self.omitted_spans = spans.len().saturating_sub(128);
        self.physical_uses = uses
            .iter()
            .take(128)
            .map(|u| (u.buffer, u.offset, u.size, u.write))
            .collect();
        self.omitted_uses = uses.len().saturating_sub(128);
    }
}
