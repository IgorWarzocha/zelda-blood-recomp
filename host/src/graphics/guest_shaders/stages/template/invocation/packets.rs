//! One captured draw's stages may finish independently of later captures.
mod activation;
use super::*;
use crate::graphics::guest_commands::prefix_trace;
use crate::graphics::native_backend::PreparationCounts;
use activation::{Activation, Next};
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
    records: Arc<nvn::RecordingPool>,
    next: usize,
    subscribed: bool,
    invocations: Captures,
    native: Arc<resident::NativeCache>,
    device: Preparation,
    tail_fault: Option<BootFault>,
}

enum Work {
    Waiting(Activation),
    Pending(nvn::PreparedMetadata<Batch>),
    Ready(Rows),
    Failed(BootFault, Captures),
    Empty,
}

/// Keep every admitted result until its original ordered owner applies accounting.
#[must_use = "Finish every admitted stage batch, including after a consumer failure"]
pub(in crate::graphics) struct StagePackets(Work);

impl StagePackets {
    pub(in crate::graphics) fn empty() -> Self {
        Self(Work::Empty)
    }

    /// Move admitted work, whether complete or not, to its original head.
    pub(in crate::graphics) fn ready(&mut self) -> bool {
        if let Work::Waiting(activation) = &self.0
            && let Some(work) = activation.take_admitted()
        {
            self.0 = work;
        }
        match &self.0 {
            Work::Waiting(_) => false,
            Work::Pending(pending) => pending.ready(),
            Work::Ready(_) | Work::Failed(..) | Work::Empty => true,
        }
    }

    pub(in crate::graphics) fn require_head(
        &mut self,
        records: &nvn::RecordingPool,
    ) -> Option<usize> {
        if let Work::Pending(batch) = &mut self.0
            && batch.require(records)
        {
            return Some(batch.serial());
        }
        None
    }

    pub(in crate::graphics) async fn wait_ready(
        &mut self,
        records: &nvn::RecordingPool,
        reservation: Option<usize>,
    ) {
        while let Work::Waiting(activation) = &self.0 {
            match activation.next() {
                Next::Admitted(work) => self.0 = work,
                Next::Flight(pending) => {
                    wait_receipt(
                        reservation.map(|r| (r, pending.flight_key())),
                        "compiler-flight",
                        reservation.map(|_| pending.executable_key()),
                        |cx| pending.poll(cx),
                    )
                    .await;
                    // The head can see the published result before the compiler
                    // thread has delivered its wake. Both advance the same owner.
                    activation.advance();
                }
            }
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
            Work::Ready(rows) => rows,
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
            Work::Waiting(_) => unreachable!("wait on the original compiler receipt"),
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
        records: &Arc<nvn::RecordingPool>,
        tail_fault: Option<BootFault>,
    ) -> StagePackets {
        let cold = invocations
            .iter()
            .flatten()
            .filter_map(StageInvocation::pending)
            .any(|pending| !pending.ready());
        if !cold && tail_fault.is_none() {
            let mut cached: [Option<Arc<StagePacket>>; 4] = Default::default();
            let mut all_hit = true;
            for (slot, invocation) in invocations.iter().enumerate() {
                if let Some(invocation) = invocation {
                    if let Some(packet) = invocation.try_cached_packet(device) {
                        cached[slot] = Some(packet);
                    } else {
                        all_hit = false;
                        break;
                    }
                }
            }
            if all_hit {
                let mut cached_iter = cached.into_iter();
                let rows = invocations.map(|invocation| {
                    let packet = cached_iter.next().unwrap();
                    invocation.map(|invocation| (Ok(packet.unwrap()), invocation.0.material, None))
                });
                return StagePackets(Work::Ready(rows));
            }
        }
        let native = self.stable.native.clone();
        let worker = device.fork();
        StagePackets(if cold {
            Work::Waiting(Activation::new(Deferred {
                records: records.clone(),
                next: 0,
                subscribed: false,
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
