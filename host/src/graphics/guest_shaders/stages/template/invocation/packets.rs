//! One captured draw's stages may finish independently of later captures.
use super::*;
use crate::graphics::guest_commands::prefix_trace;
use crate::graphics::native_backend::PreparationCounts;
use std::task::{Context, Poll};

async fn wait_receipt(
    target: Option<(usize, usize)>,
    kind: &'static str,
    executable: Option<[u8; 32]>,
    mut poll: impl FnMut(&mut Context<'_>) -> Poll<()>,
) {
    let mut suspended = false;
    std::future::poll_fn(|cx| {
        let status = poll(cx);
        if let Some((reservation, receipt)) = target
            && status.is_pending() != suspended
        {
            let edge = if status.is_pending() {
                "stage-pending"
            } else {
                "stage-ready"
            };
            let key = executable.map(super::super::super::super::startup::hex);
            let key = key.as_deref().unwrap_or("-");
            prefix_trace::event(format_args!(
                "edge={edge} reservation={reservation} kind={kind} receipt={receipt} key={key}"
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
    Option<Arc<Pending>>,
);
type Captures = [Option<StageInvocation>; 4];
type Rows = [Option<Completed>; 4];
type Batch = (Rows, PreparationCounts);

struct Deferred {
    invocations: Captures,
    native: Arc<resident::NativeCache>,
    device: Preparation,
    tail_fault: Option<BootFault>,
}

enum Work {
    Deferred(Box<Deferred>),
    Pending(nvn::PreparedMetadata<Batch>),
    Failed(BootFault, Captures),
    Empty,
}

/// Keep every admitted result until its original ordered owner applies accounting.
#[must_use = "Finish every admitted stage batch, including after a consumer failure"]
pub(in crate::graphics) struct StagePackets(Work);

impl StagePackets {
    /// Poll only. Backpressure or an actual ordered cut executes inline fallback.
    pub(in crate::graphics) fn ready(&self) -> bool {
        match &self.0 {
            Work::Deferred(_) => false,
            Work::Pending(pending) => pending.ready(),
            Work::Failed(..) | Work::Empty => true,
        }
    }

    pub(in crate::graphics) async fn wait_ready(
        &mut self,
        records: &nvn::RecordingPool,
        reservation: Option<usize>,
    ) {
        if let Work::Deferred(deferred) = &self.0 {
            // Complete the original capture verdicts first. A later mapping
            // or native packet fault cannot overtake any prior capture fault.
            let mut failure = None;
            for invocation in deferred.invocations.iter().flatten() {
                if let Some(pending) = invocation.pending() {
                    wait_receipt(
                        reservation.map(|reservation| (reservation, pending.flight_key())),
                        "compiler-flight",
                        Some(pending.executable_key()),
                        |cx| pending.poll(cx),
                    )
                    .await;
                }
                if let Err(error) = invocation.captured(deferred.device.caps()) {
                    failure = Some(error);
                    break;
                }
            }
            let Work::Deferred(deferred) = std::mem::replace(&mut self.0, Work::Empty) else {
                unreachable!();
            };
            let Deferred {
                invocations,
                native,
                device,
                tail_fault,
            } = *deferred;
            self.0 = admit(failure.or(tail_fault), records, invocations, native, device);
        }
        if let Work::Pending(batch) = &mut self.0 {
            wait_receipt(
                reservation.map(|r| (r, batch.serial())),
                "metadata",
                None,
                |cx| batch.poll_ready(records, cx),
            )
            .await;
        }
    }

    pub(in crate::graphics) fn results(
        self,
        shaders: &mut State,
        device: &mut Preparation,
    ) -> Result<[Option<Arc<StagePacket>>; 4], BootFault> {
        let rows: Rows = match self.0 {
            Work::Pending(pending) => {
                let (rows, counters) = pending.finish().map_err(fault)?;
                device.include_counters(counters);
                rows
            }
            Work::Failed(error, invocations) => {
                for invocation in invocations.into_iter().flatten() {
                    if let Some(pending) = invocation.pending() {
                        pending.install(&mut shaders.compilation);
                    }
                    StageInvocation::finish(invocation.0.material, &mut shaders.recipes);
                }
                return Err(error);
            }
            Work::Empty => Default::default(),
            Work::Deferred(_) => unreachable!("wait on the original compiler receipt"),
        };
        let mut failure = None;
        // Drain the admitted cohort even when the first stage fails. Each
        // packet stays in its original graphics stage slot.
        let packets = rows.map(|row| {
            let (packet, material, install) = row?;
            if let Some(install) = install {
                install.install(&mut shaders.compilation);
            }
            StageInvocation::finish(material, &mut shaders.recipes);
            match packet {
                Ok(packet) => Some(packet),
                Err(error) => {
                    failure.get_or_insert(error);
                    None
                }
            }
        });
        failure.map_or(Ok(packets), Err)
    }

    pub(in crate::graphics) fn finish(
        self,
        shaders: &mut State,
        device: &mut Preparation,
    ) -> Result<(), BootFault> {
        self.results(shaders, device).map(|_| ())
    }
}

fn admit(
    failure: Option<BootFault>,
    records: &nvn::RecordingPool,
    invocations: Captures,
    native: Arc<resident::NativeCache>,
    mut device: Preparation,
) -> Work {
    if let Some(error) = failure {
        return Work::Failed(error, invocations);
    }
    let count = invocations.iter().flatten().count();
    if count == 0 {
        return Work::Empty;
    }
    Work::Pending(records.prepare_owned("shader_invocations", count, move || {
        // All stages borrow the same admitted device snapshot. The original
        // ordered actor still installs each result and drains its accounting.
        let rows = invocations.map(|invocation| {
            invocation.map(|invocation| {
                let packet = invocation.packet(&native, &mut device);
                let install = invocation.pending().cloned();
                (packet, invocation.0.material, install)
            })
        });
        (rows, device.counters())
    }))
}

impl State {
    /// Capture already established scope, values and executable selection.
    /// Admission starts this draw now; later draw capture never owns its completion.
    pub(in crate::graphics) fn stream_invocations(
        &mut self,
        device: &mut Preparation,
        invocations: Captures,
        records: &nvn::RecordingPool,
        tail_fault: Option<BootFault>,
    ) -> StagePackets {
        let native = self.stable.native.clone();
        let worker = device.fork();
        let cold = invocations
            .iter()
            .flatten()
            .filter_map(StageInvocation::pending)
            .any(|pending| !pending.ready());
        StagePackets(if cold {
            Work::Deferred(Box::new(Deferred {
                invocations,
                native,
                device: worker,
                tail_fault,
            }))
        } else {
            let failure = invocations
                .iter()
                .flatten()
                .find_map(|invocation| invocation.captured(device.caps()).err())
                .or(tail_fault);
            admit(failure, records, invocations, native, worker)
        })
    }
}
