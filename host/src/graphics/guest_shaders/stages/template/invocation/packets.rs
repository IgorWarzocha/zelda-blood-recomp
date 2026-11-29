//! One captured draw's stages may finish independently of later captures.
mod activation;
use super::*;
use crate::graphics::native_backend::PreparationCounts;
use activation::{Activation, Next};
use std::task::{Context, Poll};

async fn wait_receipt(mut poll: impl FnMut(&mut Context<'_>) -> Poll<()>) {
    std::future::poll_fn(|cx| poll(cx)).await;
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
    touch_epoch: u64,
    tail_fault: Option<BootFault>,
}

enum Work {
    Waiting(Activation),
    Pending(nvn::PreparedMetadata<Batch>),
    Ready(Rows),
    Failed(BootFault, Box<Captures>),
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
        _reservation: Option<usize>,
    ) {
        while let Work::Waiting(activation) = &self.0 {
            match activation.next() {
                Next::Admitted(work) => self.0 = work,
                Next::Flight(pending) => {
                    wait_receipt(|cx| pending.poll(cx)).await;
                    // The head can see the published result before the compiler
                    // thread has delivered its wake. Both advance the same owner.
                    activation.advance();
                }
            }
        }
        if let Work::Pending(batch) = &mut self.0 {
            wait_receipt(|cx| batch.poll_ready(records, cx)).await;
        }
    }

    pub(in crate::graphics) fn results(
        self,
        shaders: &State,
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
                for invocation in (*invocations).into_iter().flatten() {
                    if let Some(pending) = invocation.pending() {
                        pending.install(&shaders.compilation, &shaders.artifact_touch_epoch);
                    }
                    StageInvocation::finish(invocation.0.material, &shaders.recipes);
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
                install.install(&shaders.compilation, &shaders.artifact_touch_epoch);
            }
            StageInvocation::finish(material, &shaders.recipes);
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
        shaders: &State,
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
    touch_epoch: u64,
) -> Work {
    if let Some(error) = failure {
        return Work::Failed(error, Box::new(invocations));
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
                let packet = invocation.packet(&native, &mut device, touch_epoch);
                let install = invocation.pending().cloned();
                (packet, invocation.0.material, install)
            })
        });
        (rows, device.counters())
    }))
}

impl State {
    pub(in crate::graphics) fn has_pending_stage(invocations: &Captures) -> bool {
        invocations
            .iter()
            .flatten()
            .filter_map(StageInvocation::pending)
            .any(|pending| !pending.ready())
    }

    pub(in crate::graphics) fn require_invocation(&self, invocation: &StageInvocation) {
        if let Some(pending) = invocation.pending()
            && !pending.ready()
        {
            pending.require();
        }
    }

    pub(in crate::graphics) fn require_invocations(&self, invocations: &Captures) {
        for invocation in invocations.iter().flatten() {
            self.require_invocation(invocation);
        }
    }

    pub(in crate::graphics) fn discard_invocations(&self, invocations: Captures) {
        for invocation in invocations.into_iter().flatten() {
            if let Some(pending) = invocation.pending() {
                pending.install(&self.compilation, &self.artifact_touch_epoch);
            }
            StageInvocation::finish(invocation.0.material, &self.recipes);
        }
    }

    /// Execute stage packet preparation end-to-end on the calling worker core,
    /// bypassing micro-job dispatch to `RecordingPool`.
    pub(in crate::graphics) fn resolve_invocations_inline(
        &self,
        device: &mut Preparation,
        invocations: Captures,
        tail_fault: Option<BootFault>,
    ) -> Result<[Option<Arc<StagePacket>>; 4], BootFault> {
        self.require_invocations(&invocations);
        for invocation in invocations.iter().flatten() {
            if let Some(pending) = invocation.pending()
                && !pending.ready()
            {
                pending.wait_blocking();
            }
        }
        let capture_failure = invocations
            .iter()
            .flatten()
            .find_map(|invocation| invocation.captured(device.caps()).err())
            .or(tail_fault);
        if let Some(error) = capture_failure {
            for invocation in invocations.into_iter().flatten() {
                if let Some(pending) = invocation.pending() {
                    pending.install(&self.compilation, &self.artifact_touch_epoch);
                }
                StageInvocation::finish(invocation.0.material, &self.recipes);
            }
            return Err(error);
        }
        let native = &self.stable.native;
        let touch_epoch = self
            .artifact_touch_epoch
            .load(std::sync::atomic::Ordering::Relaxed);
        let mut failure = None;
        let packets = invocations.map(|invocation| {
            let invocation = invocation?;
            let packet = if let Some(cached) = invocation.try_cached_packet(device) {
                Ok(cached)
            } else {
                invocation.packet(native, device, touch_epoch)
            };
            if let Some(install) = invocation.pending() {
                install.install(&self.compilation, &self.artifact_touch_epoch);
            }
            StageInvocation::finish(invocation.0.material, &self.recipes);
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

    /// Capture already established scope, values and executable selection.
    /// Admission starts this draw now; later draw capture never owns its completion.
    pub(in crate::graphics) fn stream_invocations(
        &self,
        device: &mut Preparation,
        invocations: Captures,
        records: &Arc<nvn::RecordingPool>,
        tail_fault: Option<BootFault>,
    ) -> StagePackets {
        let cold = Self::has_pending_stage(&invocations);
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
        let touch_epoch = self
            .artifact_touch_epoch
            .load(std::sync::atomic::Ordering::Relaxed);
        StagePackets(if cold {
            Work::Waiting(Activation::new(Deferred {
                records: records.clone(),
                next: 0,
                subscribed: false,
                invocations,
                native,
                device: worker,
                touch_epoch,
                tail_fault,
            }))
        } else {
            let failure = invocations
                .iter()
                .flatten()
                .find_map(|invocation| invocation.captured(device.caps()).err())
                .or(tail_fault);
            admit(failure, records, invocations, native, worker, touch_epoch)
        })
    }
}
