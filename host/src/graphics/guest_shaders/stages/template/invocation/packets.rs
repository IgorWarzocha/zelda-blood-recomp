//! One captured draw's stages may finish independently of later captures.
use super::*;
use crate::graphics::guest_commands::prefix_trace;
use std::task::{Context, Poll};

async fn wait_receipt(
    target: Option<(usize, usize)>,
    kind: &'static str,
    mut poll: impl FnMut(&mut Context<'_>) -> Poll<()>,
) {
    let mut suspended = false;
    std::future::poll_fn(|cx| {
        let status = poll(cx);
        if let Some((reservation, receipt)) = target
            && (status.is_pending() || suspended)
        {
            let edge = if status.is_pending() {
                "stage-pending"
            } else {
                "stage-ready"
            };
            prefix_trace::event(format_args!(
                "edge={edge} reservation={reservation} kind={kind} receipt={receipt}"
            ));
        }
        suspended |= status.is_pending();
        status
    })
    .await;
}

type Completed = (
    Result<Arc<StagePacket>, BootFault>,
    MaterialLease,
    (usize, usize),
    Option<Arc<Pending>>,
);

struct Deferred {
    invocations: Vec<StageInvocation>,
    native: Arc<resident::NativeCache>,
    factory: Box<dyn Fn() -> Preparation + Send + Sync>,
    tail_fault: Option<BootFault>,
}

fn prepare(
    records: &nvn::RecordingPool,
    invocations: Vec<StageInvocation>,
    native: Arc<resident::NativeCache>,
    factory: impl Fn() -> Preparation + Send + Sync + 'static,
) -> Result<nvn::PreparedBatch<Completed>, BootFault> {
    records
        .prepare_owned("shader_invocations", invocations, move |invocation| {
            let mut device = factory();
            // No packet worker waits on compiler work or a nested metadata job.
            let packet = invocation.packet(&native, &mut device);
            let install = invocation.pending().cloned();
            (packet, invocation.0.material, device.counters(), install)
        })
        .map_err(fault)
}

/// Keep every admitted result until its original ordered owner applies accounting.
#[must_use = "Finish every admitted stage batch, including after a consumer failure"]
pub(in crate::graphics) struct StagePackets {
    deferred: Option<Box<Deferred>>,
    pending: Option<nvn::PreparedBatch<Completed>>,
    completed: std::vec::IntoIter<Completed>,
    failure: Option<BootFault>,
    failed_capture: Vec<StageInvocation>,
}

impl StagePackets {
    /// Poll only. Backpressure or an actual ordered cut executes inline fallback.
    pub(in crate::graphics) fn ready(&mut self) -> bool {
        self.deferred.is_none() && self.pending.as_mut().is_none_or(nvn::PreparedBatch::ready)
    }

    pub(in crate::graphics) async fn wait_ready(
        &mut self,
        records: &nvn::RecordingPool,
        reservation: Option<usize>,
    ) {
        if let Some(deferred) = self.deferred.as_ref() {
            // Complete the original capture verdicts first. A later mapping
            // or native packet fault cannot overtake any prior capture fault.
            let device = (deferred.factory)();
            let mut failure = None;
            for invocation in &deferred.invocations {
                if let Some(pending) = invocation.pending() {
                    wait_receipt(
                        reservation.map(|reservation| (reservation, pending.flight_key())),
                        "compiler-flight",
                        |cx| pending.poll(cx),
                    )
                    .await;
                }
                if let Err(error) = invocation.captured(device.caps()) {
                    failure = Some(error);
                    break;
                }
            }
            let Deferred {
                invocations,
                native,
                factory,
                tail_fault,
            } = *self.deferred.take().unwrap();
            self.admit_preparation(
                failure.or(tail_fault),
                records,
                invocations,
                native,
                factory,
            );
        }
        if let Some(batch) = self.pending.as_mut() {
            wait_receipt(reservation.zip(batch.pending_serial()), "metadata", |cx| {
                batch.poll_ready(records, cx)
            })
            .await;
        }
    }

    pub(in crate::graphics) fn next(
        &mut self,
        shaders: &mut State,
        device: &mut Preparation,
    ) -> Option<Result<Arc<StagePacket>, BootFault>> {
        assert!(
            self.deferred.is_none(),
            "wait on the exact compiler receipt before ordered issue"
        );
        if let Some(pending) = self.pending.take() {
            match pending.finish() {
                Ok(rows) => self.completed = rows.into_iter(),
                Err(error) => self.failure = Some(fault(error)),
            }
        }
        if let Some(error) = self.failure.take() {
            for invocation in self.failed_capture.drain(..) {
                if let Some(pending) = invocation.pending() {
                    pending.install(&mut shaders.compilation);
                }
                StageInvocation::finish(invocation.0.material, &mut shaders.recipes);
            }
            return Some(Err(error));
        }
        let (packet, material, counters, install) = self.completed.next()?;
        if let Some(install) = install {
            install.install(&mut shaders.compilation);
        }
        device.include_counters(counters);
        StageInvocation::finish(material, &mut shaders.recipes);
        Some(packet)
    }

    pub(in crate::graphics) fn finish(
        &mut self,
        shaders: &mut State,
        device: &mut Preparation,
    ) -> Result<(), BootFault> {
        let mut failure = None;
        while let Some(result) = self.next(shaders, device) {
            if failure.is_none() {
                failure = result.err();
            }
        }
        failure.map_or(Ok(()), Err)
    }

    fn admit_preparation(
        &mut self,
        failure: Option<BootFault>,
        records: &nvn::RecordingPool,
        invocations: Vec<StageInvocation>,
        native: Arc<resident::NativeCache>,
        factory: impl Fn() -> Preparation + Send + Sync + 'static,
    ) {
        if let Some(error) = failure {
            self.failure = Some(error);
            self.failed_capture = invocations;
        } else {
            match prepare(records, invocations, native, factory) {
                Ok(batch) => self.pending = Some(batch),
                Err(error) => self.failure = Some(error),
            }
        }
    }
}

impl State {
    /// Capture already established scope, values and executable selection.
    /// Admission starts this draw now; later draw capture never owns its completion.
    pub(in crate::graphics) fn stream_invocations(
        &mut self,
        device: &mut Preparation,
        _resources: &ReadResources,
        invocations: Vec<StageInvocation>,
        records: &nvn::RecordingPool,
        tail_fault: Option<BootFault>,
    ) -> StagePackets {
        let native = self.stable.native.clone();
        let factory = device.factory();
        let cold = invocations
            .iter()
            .filter_map(StageInvocation::pending)
            .any(|pending| !pending.ready());
        let mut packets = StagePackets {
            deferred: None,
            pending: None,
            completed: Vec::new().into_iter(),
            failure: None,
            failed_capture: Vec::new(),
        };
        if cold {
            packets.deferred = Some(Box::new(Deferred {
                invocations,
                native,
                factory: Box::new(factory),
                tail_fault,
            }));
        } else {
            let failure = invocations
                .iter()
                .find_map(|invocation| invocation.captured(device.caps()).err())
                .or(tail_fault);
            packets.admit_preparation(failure, records, invocations, native, factory);
        }
        packets
    }
}
