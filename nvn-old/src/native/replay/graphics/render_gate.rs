//! Evaluate guest render eligibility before acquiring target write ownership.
use super::{Error, Executor};
use crate::native::DeviceSession;
use crate::native::virtual_pool::RangeCursor;
use crate::record::{CounterCompare, RenderCondition};

impl Executor {
    fn read_mapped_render_predicate(
        &mut self,
        runtime: &DeviceSession,
        first: u64,
        second: u64,
    ) -> Result<Option<[u64; 2]>, Error> {
        let (spans, generation) = {
            let catalog = runtime.pool_catalog()?;
            let mut cursor = RangeCursor::new(&catalog);
            let mut mapped_word = |address| {
                cursor
                    .resolve(address, 8)
                    .ok()?
                    .single_span()
                    .filter(|span| span.cpu_address.is_some())
            };
            let (Some(a), Some(b)) = (mapped_word(first), mapped_word(second)) else {
                return Ok(None);
            };
            ([a, b], catalog.mapping_generation())
        };

        // The renderer loan excludes new GPU writers across this admission
        // and the operand reads. Concurrent completion already owns registered
        // publications; those dependencies outlive their actual canonical stores.
        let fixed = runtime.recorded_timestamp_words([first, second], spans, generation)?;
        match fixed {
            [false, false] => runtime.counter_span_dependency(&spans)?,
            [false, true] => runtime.counter_span_dependency(&spans[..1])?,
            [true, false] => runtime.counter_span_dependency(&spans[1..])?,
            [true, true] => {}
        }
        self.canonical_texture_word_data(runtime, &spans)?;
        // Two sequential reads, not a pair snapshot. Retain live AddressSpace
        // permissions but discard all values or read faults on a catalogue
        // change, including a newly installed competing logical owner.
        let words = (|| -> Result<[u64; 2], Error> {
            Ok([
                runtime.canonical_read_mapped_word(spans[0], fixed[0])?,
                runtime.canonical_read_mapped_word(spans[1], fixed[1])?,
            ])
        })();
        if runtime.pool_catalog()?.mapping_generation() != generation {
            return Ok(None);
        }
        if words.is_ok() && fixed != [false; 2] {
            observe_timestamp_operand(fixed);
        }
        words.map(Some)
    }

    pub(super) fn graphics_render_gate(
        &mut self,
        runtime: &DeviceSession,
        enabled: bool,
        condition: Option<RenderCondition>,
    ) -> Result<bool, Error> {
        if let Some(condition) = condition.filter(|_| enabled) {
            let address = condition.address.value();
            let second = address.checked_add(16).ok_or(Error::Argument)?;
            let exact = self.replay_can_retry(runtime)
                && runtime.native_gpu_guard_active()
                && runtime.frame_dump.is_none();
            let mapped = if exact {
                self.read_mapped_render_predicate(runtime, address, second)?
            } else {
                None
            };
            let [a, b] = if let Some(words) = mapped {
                words
            } else {
                if exact {
                    let mut operands = runtime.gpu_spans(address, 8)?;
                    operands.extend(runtime.gpu_spans(second, 8)?);
                    self.canonical_texture_words(runtime, &operands)?;
                } else {
                    self.materialize_texture_address(runtime, address, 24)?;
                }
                let read = |address| -> Result<u64, Error> {
                    let bytes = runtime.gpu_read(address, 8)?;
                    Ok(u64::from_le_bytes(
                        bytes.try_into().map_err(|_| Error::Argument)?,
                    ))
                };
                [read(address)?, read(second)?]
            };
            let admitted = match condition.compare {
                CounterCompare::Equal => a == b,
                CounterCompare::NotEqual => a != b,
            };
            if exact && platform::frame_trace::active() {
                use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
                static RESULTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
                let count = RESULTS[usize::from(admitted)].fetch_add(1, Relaxed) + 1;
                if count.is_power_of_two() {
                    eprintln!(
                        "nvn: exact render predicate command={:?} admitted={admitted} count={count} mapped_stack={}; two canonical words consumed, no PTE release",
                        self.command_cursor,
                        mapped.is_some(),
                    );
                }
            }
            return Ok(admitted);
        }
        Ok(enabled)
    }

    pub(super) fn attachment_render_gate(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<bool, Error> {
        let state = &self.active.graphics.snapshot;
        self.graphics_render_gate(runtime, state.render, state.condition)
    }
}

fn observe_timestamp_operand(fixed: [bool; 2]) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CONSUMERS: AtomicU64 = AtomicU64::new(0);
    let count = CONSUMERS.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: timestamp-only render predicates={count} operands={fixed:?}; original report and fault-gated publication still execute"
        );
    }
}
