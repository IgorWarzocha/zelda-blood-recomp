//! Fixed fetches reuse the same resident owner and its original input receipt.
use super::*;
use crate::native::DeviceSession;

#[derive(Clone, Copy)]
struct Consumer {
    slot: usize,
    indirect: bool,
}

#[derive(Default)]
pub(super) struct Counters {
    calls: u64,
    requests: [[u64; 4]; 3],
    reused: [[u64; 4]; 3],
    indirect: [u64; 2],
    reused_bytes: u64,
}

impl Counters {
    fn record(&mut self, consumer: Consumer, outcome: &Outcome) {
        let coverage = outcome.coverage as usize;
        self.calls += 1;
        self.requests[consumer.slot][coverage] += 1;
        self.indirect[0] += u64::from(consumer.indirect);
        if outcome.reused {
            self.reused[consumer.slot][coverage] += 1;
            self.indirect[1] += u64::from(consumer.indirect);
            self.reused_bytes = self.reused_bytes.saturating_add(outcome.binding.2);
        }
        if self.calls.is_power_of_two() {
            eprintln!(
                "nvn: fixed input admissions requests={} vertex_cpu_gpu_mixed_unproven={:?} vertex_reused={:?} index_cpu_gpu_mixed_unproven={:?} index_reused={:?} arguments_cpu_gpu_mixed_unproven={:?} arguments_reused={:?} indirect_requests={} indirect_reused={} reused_binding_bytes={}; source classes describe original complete receipts, not clipped subwindows or transfer traffic; current producers, mapping, native coverage and physical protection retained",
                self.calls,
                self.requests[0],
                self.reused[0],
                self.requests[1],
                self.reused[1],
                self.requests[2],
                self.reused[2],
                self.indirect[0],
                self.indirect[1],
                self.reused_bytes,
            );
        }
    }
}

impl Admission {
    pub(in crate::native::replay) fn fixed_buffer(
        &mut self,
        executor: &mut Executor,
        runtime: &DeviceSession,
        range: Range,
        transients: &mut Vec<u64>,
        readonly: Option<&ReadOnlyInputs>,
        kind: InputKind,
        indirect: bool,
    ) -> Result<(u64, u64, u64), Error> {
        let slot = match kind {
            InputKind::Vertex => 0,
            InputKind::Index => 1,
            _ => return Err(Error::Argument),
        };
        self.fixed_input(
            executor,
            runtime,
            range,
            transients,
            readonly,
            kind,
            Consumer { slot, indirect },
        )
    }

    fn fixed_input(
        &mut self,
        executor: &mut Executor,
        runtime: &DeviceSession,
        mut range: Range,
        transients: &mut Vec<u64>,
        readonly: Option<&ReadOnlyInputs>,
        kind: InputKind,
        consumer: Consumer,
    ) -> Result<(u64, u64, u64), Error> {
        let original_tail = (range.size == 0).then_some(range);
        let mapped = if range.size == 0 && range.address != 0 {
            let catalog = runtime.pool_catalog()?;
            let span = catalog.contiguous(range.address).map_err(|error| {
                error.context(format!(
                    "resolve unsized GPU buffer at {:#x}",
                    range.address
                ))
            })?;
            range.size = span.size;
            Some((catalog.mapping_generation(), span))
        } else {
            None
        };
        // This resolves the original entire mapped tail, never a guessed
        // bound from GPU indices or indirect arguments. Fixed readonly
        // qualification is unchanged and remains absent on unknown fetches.
        let outcome = self.range_inner(
            executor,
            runtime,
            range,
            transients,
            mapped,
            readonly,
            kind,
            original_tail,
        )?;
        self.fixed.record(consumer, &outcome);
        Ok(outcome.binding)
    }
}

impl Executor {
    pub(in crate::native::replay) fn retained_indirect_input(
        &mut self,
        runtime: &DeviceSession,
        range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        let mut admission = std::mem::take(&mut self.native_input_admission);
        let result = admission.fixed_input(
            self,
            runtime,
            range,
            transients,
            None,
            InputKind::Index,
            Consumer {
                slot: 2,
                indirect: true,
            },
        );
        // Source gates and queued copies can suspend. Restore the same owner
        // on every Result path, for indirect draw and compute arguments alike.
        self.native_input_admission = admission;
        result
    }
}
