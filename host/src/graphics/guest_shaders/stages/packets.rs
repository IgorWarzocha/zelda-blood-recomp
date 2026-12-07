//! Stream captured stage invocations into native packets, overlapping cold compilation.
use super::*;
use crate::graphics::{
    guest_shaders::resident::{NativeCache, PacketInputs, StagePacket},
    native_backend::PreparationCounts,
};
use std::task::{Context, Poll, Wake, Waker};

pub(in crate::graphics) struct StageInvocationRequest<'a> {
    pub bindings: &'a dyn BindingRead,
    pub launch: Launch,
    pub site: &'a StageSite,
    pub words: RootWords,
    pub textures: Option<&'a DescriptorPool>,
}

pub(in crate::graphics) struct StageInvocation {
    template: Arc<StageTemplate>,
    executable: Selection,
    operands: Operands,
    words: RootWords,
    launch: Launch,
    active_slots: u32,
}

impl StageInvocation {
    pub(super) fn new(
        template: Arc<StageTemplate>,
        executable: Selection,
        operands: Operands,
        words: RootWords,
        launch: Launch,
        active_slots: u32,
    ) -> Self {
        Self {
            template,
            executable,
            operands,
            words,
            launch,
            active_slots,
        }
    }

    fn pending(&self) -> Option<&Arc<Pending>> {
        match &self.executable {
            Selection::Ready(_) => None,
            Selection::Pending(pending) => Some(pending),
        }
    }

    fn captured(&self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        if let Some(pending) = self.pending() {
            pending.resolve(caps)?;
        }
        Ok(())
    }

    fn packet(
        &self,
        cache: &NativeCache,
        device: &mut Preparation,
        touch_epoch: u64,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let pending_resolved;
        let (artifact, link) = match &self.executable {
            Selection::Ready((artifact, link, _)) => (artifact, link),
            Selection::Pending(pending) => {
                let (artifact, link, receipt) = pending.resolve(device.caps())?;
                self.template
                    .promote(pending, &artifact, &link, receipt, touch_epoch);
                pending_resolved = (artifact, link);
                (&pending_resolved.0, &pending_resolved.1)
            }
        };
        let inputs = PacketInputs {
            source: &self.template.source,
            analysis: &self.template.program.analysis,
            artifact,
            layout: &link.layout,
            graphics_request: link.graphics_request.as_ref(),
            rate_selector: link.rate_selector,
            runtime_directory: link.runtime_directory,
            scene_stage: self.template.program.scene_stage,
            scene_origin_reader: self.template.program.scene_origin_reader,
            operands: &self.operands,
            words: self.words,
            driver_patch: self.launch.driver_patch(),
            patch_first_group: matches!(
                self.launch,
                Launch::MeshIndirect {
                    first_in_root: true,
                    ..
                }
            ),
            active_slots: self.active_slots,
        };
        resident::materialize(&inputs, cache, device)
    }
}

type Captures = [Option<StageInvocation>; 4];
type Completed = (Result<Arc<StagePacket>, BootFault>, Option<Arc<Pending>>);
type Rows = [Option<Completed>; 4];
type Batch = (Rows, PreparationCounts);

struct Deferred {
    records: Arc<nvn::RecordingPool>,
    next: usize,
    subscribed: bool,
    invocations: Captures,
    native: Arc<NativeCache>,
    device: Preparation,
    touch_epoch: u64,
    tail_fault: Option<BootFault>,
}

enum ActivationState {
    Captured(Deferred),
    Admitted(Work),
    Taken,
}

enum Next {
    Flight(Arc<Pending>),
    Admitted(Work),
}

struct FlightWake(Weak<Mutex<ActivationState>>);

impl Wake for FlightWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if let Some(state) = self.0.upgrade() {
            let waker = Waker::from(self.clone());
            advance(&mut state.lock().unwrap(), &waker);
        }
    }
}

struct Activation {
    state: Arc<Mutex<ActivationState>>,
    notify: Arc<FlightWake>,
}

impl Activation {
    fn new(captured: Deferred) -> Self {
        let state = Arc::new(Mutex::new(ActivationState::Captured(captured)));
        let notify = Arc::new(FlightWake(Arc::downgrade(&state)));
        let activation = Self { state, notify };
        activation.advance();
        activation
    }

    fn advance(&self) {
        self.notify.wake_by_ref();
    }

    fn take_admitted(&self) -> Option<Work> {
        let mut state = self.state.lock().unwrap();
        if matches!(*state, ActivationState::Admitted(_)) {
            let ActivationState::Admitted(work) =
                std::mem::replace(&mut *state, ActivationState::Taken)
            else {
                unreachable!()
            };
            Some(work)
        } else {
            None
        }
    }

    fn next(&self) -> Next {
        let mut state = self.state.lock().unwrap();
        if let ActivationState::Captured(batch) = &*state {
            let invocation = batch.invocations[batch.next].as_ref().unwrap();
            return Next::Flight(invocation.pending().unwrap().clone());
        }
        let ActivationState::Admitted(work) =
            std::mem::replace(&mut *state, ActivationState::Taken)
        else {
            unreachable!("packet cohort transferred once")
        };
        Next::Admitted(work)
    }
}

impl Drop for Activation {
    fn drop(&mut self) {
        let prior = std::mem::replace(&mut *self.state.lock().unwrap(), ActivationState::Taken);
        if let ActivationState::Admitted(Work::Pending(receipt)) = prior {
            receipt.cancel_deferred();
        }
    }
}

fn advance(state: &mut ActivationState, waker: &Waker) {
    let ActivationState::Captured(batch) = state else {
        return;
    };
    let mut failure = None;
    while let Some(slot) = batch.invocations.get(batch.next) {
        if let Some(invocation) = slot {
            if let Some(pending) = invocation.pending()
                && !pending.ready()
                && (batch.subscribed || !pending.subscribe_capture(waker))
            {
                batch.subscribed = true;
                return;
            }
            batch.subscribed = false;
            if let Err(error) = invocation.captured(batch.device.caps()) {
                failure = Some(error);
                break;
            }
        }
        batch.next += 1;
    }
    let ActivationState::Captured(batch) = std::mem::replace(state, ActivationState::Taken) else {
        unreachable!()
    };
    *state = ActivationState::Admitted(admit(
        failure.or(batch.tail_fault),
        &batch.records,
        batch.invocations,
        batch.native,
        batch.device,
        batch.touch_epoch,
    ));
}

fn admit(
    failure: Option<BootFault>,
    records: &nvn::RecordingPool,
    invocations: Captures,
    native: Arc<NativeCache>,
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
        let rows = invocations.map(|invocation| {
            invocation.map(|invocation| {
                let packet = invocation.packet(&native, &mut device, touch_epoch);
                let install = invocation.pending().cloned();
                (packet, install)
            })
        });
        (rows, device.counters())
    }))
}

enum Work {
    Waiting(Activation),
    Pending(nvn::PreparedMetadata<Batch>),
    Ready(Rows),
    Failed(BootFault, Box<Captures>),
    Empty,
}

async fn wait_receipt(mut poll: impl FnMut(&mut Context<'_>) -> Poll<()>) {
    std::future::poll_fn(|cx| poll(cx)).await;
}

#[must_use = "Finish every admitted stage batch, including after a consumer failure"]
pub(in crate::graphics) struct StagePackets(Work);

impl StagePackets {
    pub(in crate::graphics) fn empty() -> Self {
        Self(Work::Empty)
    }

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
                }
                return Err(error);
            }
            Work::Empty => Default::default(),
            Work::Waiting(_) => unreachable!("wait on the original compiler receipt"),
        };
        let mut failure = None;
        let packets = rows.map(|row| {
            let (packet, install) = row?;
            if let Some(install) = install {
                install.install(&shaders.compilation, &shaders.artifact_touch_epoch);
            }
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
        }
    }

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
            }
            return Err(error);
        }
        let native = &self.stable.native;
        let touch_epoch = self.artifact_touch_epoch.load(Relaxed);
        let mut failure = None;
        let packets = invocations.map(|invocation| {
            let invocation = invocation?;
            let packet = invocation.packet(native, device, touch_epoch);
            if let Some(install) = invocation.pending() {
                install.install(&self.compilation, &self.artifact_touch_epoch);
            }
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

    pub(in crate::graphics) fn stream_invocations(
        &self,
        device: &mut Preparation,
        invocations: Captures,
        records: &Arc<nvn::RecordingPool>,
        tail_fault: Option<BootFault>,
    ) -> StagePackets {
        let cold = Self::has_pending_stage(&invocations);
        let touch_epoch = self.artifact_touch_epoch.load(Relaxed);
        if !cold && tail_fault.is_none() {
            let native = &self.stable.native;
            let rows = invocations.map(|invocation| {
                invocation.map(|invocation| {
                    let packet = invocation.packet(native, device, touch_epoch);
                    let install = invocation.pending().cloned();
                    (packet, install)
                })
            });
            return StagePackets(Work::Ready(rows));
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
