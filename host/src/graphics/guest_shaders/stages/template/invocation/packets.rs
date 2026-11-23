//! One captured draw's stages may finish independently of later captures.
use super::*;

type Completed = (
    Result<Arc<StagePacket>, BootFault>,
    MaterialLease,
    (usize, usize),
);

/// Keep every admitted result until its original ordered owner applies accounting.
#[must_use = "Finish every admitted stage batch, including after a consumer failure"]
pub(in crate::graphics) struct StagePackets {
    pending: Option<nvn::PreparedBatch<Completed>>,
    completed: std::vec::IntoIter<Completed>,
    failure: Option<BootFault>,
}

impl StagePackets {
    /// Poll only. Backpressure or an actual ordered cut executes inline fallback.
    pub(in crate::graphics) fn ready(&mut self) -> bool {
        self.pending.as_mut().is_none_or(nvn::PreparedBatch::ready)
    }

    pub(in crate::graphics) async fn wait_ready(&mut self, records: &nvn::RecordingPool) {
        if let Some(batch) = self.pending.as_mut() {
            std::future::poll_fn(|cx| batch.poll_ready(records, cx)).await;
        }
    }

    pub(in crate::graphics) fn next(
        &mut self,
        shaders: &mut State,
        device: &mut Preparation,
    ) -> Option<Result<Arc<StagePacket>, BootFault>> {
        if let Some(pending) = self.pending.take() {
            match pending.finish() {
                Ok(rows) => self.completed = rows.into_iter(),
                Err(error) => self.failure = Some(fault(error)),
            }
        }
        if let Some(error) = self.failure.take() {
            return Some(Err(error));
        }
        let (packet, material, counters) = self.completed.next()?;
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
    ) -> Result<StagePackets, BootFault> {
        let native = self.stable.native.clone();
        let factory = device.factory();
        let pending = records
            .prepare_owned("shader_invocations", invocations, move |invocation| {
                let mut device = factory();
                // Nested upload work remains local to this already admitted worker.
                let packet = invocation.packet(&native, &mut device, None);
                (packet, invocation.0.material, device.counters())
            })
            .map_err(fault)?;
        Ok(StagePackets {
            pending: Some(pending),
            completed: Vec::new().into_iter(),
            failure: None,
        })
    }
}
