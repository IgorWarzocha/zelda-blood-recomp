//! Admit recipes in guest order; materialize only their owned native products in parallel.
use super::*;
use crate::graphics::{guest_memory::ReadResources, native_backend::Preparation};

impl State {
    pub(in crate::graphics) fn capture_packet(
        &mut self,
        device: &mut Preparation,
        resources: &ReadResources,
        request: StageRequest<'_>,
        records: &nvn::RecordingPool,
    ) -> Result<Captured, BootFault> {
        self.capture_planned_packet(device, resources, request, records, None)
    }

    pub(in crate::graphics) fn plan_sources(
        &mut self,
        requests: Vec<PlanningRequest>,
        records: &nvn::RecordingPool,
    ) -> Result<Plans, BootFault> {
        self.recipes.plan_sources(requests, records)
    }

    pub(in crate::graphics) fn capture_planned_packet(
        &mut self,
        device: &mut Preparation,
        resources: &ReadResources,
        request: StageRequest<'_>,
        records: &nvn::RecordingPool,
        plans: Option<&mut Plans>,
    ) -> Result<Captured, BootFault> {
        let pools = pools::Pools::new(resources, request.textures, request.samplers, records);
        self.recipes.capture(
            &mut self.compilation,
            request,
            &pools,
            &self.stable,
            device,
            plans,
        )
    }

    pub(in crate::graphics) fn prepare_packet(
        &mut self,
        device: &mut Preparation,
        resources: &ReadResources,
        request: StageRequest<'_>,
        records: &nvn::RecordingPool,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let captured = self.capture_packet(device, resources, request, records)?;
        self.materialize_packet(device, resources, captured, records)
    }

    pub(in crate::graphics) fn materialize_packet(
        &mut self,
        device: &mut Preparation,
        resources: &ReadResources,
        captured: Captured,
        records: &nvn::RecordingPool,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let result = captured.packet(&self.stable.native, device, Some(records));
        self.recipes.finish(&captured, resources.descriptor_scope());
        result
    }

    pub(in crate::graphics) fn materialize_packets(
        &mut self,
        device: &mut Preparation,
        resources: &ReadResources,
        captured: Vec<Captured>,
        records: &nvn::RecordingPool,
    ) -> Result<Vec<Result<Arc<StagePacket>, BootFault>>, BootFault> {
        if captured.len() < 8 {
            return Ok(captured
                .into_iter()
                .map(|captured| self.materialize_packet(device, resources, captured, records))
                .collect());
        }
        let native = self.stable.native.clone();
        let factory = device.factory();
        let jobs = captured.clone();
        let completed = records
            .map_owned("shader_packets", jobs, 4, move |captured| {
                let mut device = factory();
                // Root packing runs in this same job. It never waits on a child
                // queued behind the packet in the shared recording worker pool.
                let packet = captured.packet(&native, &mut device, None);
                (packet, device.counters())
            })
            .map_err(fault)?;
        let mut results = Vec::with_capacity(completed.len());
        for (captured, (result, counters)) in captured.iter().zip(completed) {
            device.include_counters(counters);
            self.recipes.finish(captured, resources.descriptor_scope());
            results.push(result);
        }
        Ok(results)
    }
}

/// Scene companions keep their existing draw-boundary path. This only decides
/// when to drain a preparation batch; it never selects or enables a draw.
pub(in crate::graphics) fn scene_boundary(
    source: Option<&Arc<n::Source>>,
) -> Result<bool, BootFault> {
    let Some(source) = source else {
        return Ok(false);
    };
    Ok(source.scene_postprocess_stage().map_err(fault)?.is_some()
        || source.original_identity().map_err(fault)? == scene::ORIGIN_SOURCE)
}
