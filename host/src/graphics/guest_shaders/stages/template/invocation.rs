//! Values and original-scope leases for exactly one ordered execution of a stage plan.
use super::*;
use crate::graphics::guest_memory::PointerWitness;
mod packets;
pub(in crate::graphics) use packets::StagePackets;

pub(in crate::graphics) struct StageInvocationRequest<'a> {
    pub bindings: &'a dyn BindingRead,
    pub launch: Launch,
    pub site: &'a StageSite,
    pub words: RootWords,
    pub textures: Option<&'a DescriptorPool>,
    pub samplers: Option<&'a DescriptorPool>,
}

struct MaterialLease {
    selected: materials::Selected,
    scope: Arc<DescriptorScope>,
}

pub(in crate::graphics) struct StageInvocation(Box<Values>);

struct Values {
    template: Arc<StageTemplate>,
    executable: executable::Executable,
    material: MaterialLease,
    banks: Banks,
    windows: Vec<Window>,
    pointer_witness: Option<Arc<PointerWitness>>,
    hints: Vec<Option<u64>>,
    words: RootWords,
    launch: Launch,
    site: StageSite,
}

impl StageInvocation {
    pub(super) fn new(
        template: Arc<StageTemplate>,
        executable: executable::Executable,
        selected: materials::Selected,
        scope: Arc<DescriptorScope>,
        banks: Banks,
        windows: Vec<Window>,
        pointer_witness: Option<Arc<PointerWitness>>,
        hints: Vec<Option<u64>>,
        words: RootWords,
        launch: Launch,
        site: StageSite,
    ) -> Self {
        Self(Box::new(Values {
            template,
            executable,
            material: MaterialLease { selected, scope },
            banks,
            windows,
            pointer_witness,
            hints,
            words,
            launch,
            site,
        }))
    }

    fn packet(
        &self,
        cache: &resident::NativeCache,
        device: &mut Preparation,
        _records: Option<&nvn::RecordingPool>,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let values = &*self.0;
        let link = &values.executable.link;
        let inputs = resident::PacketInputs {
            source: &values.template.source,
            artifact: &values.executable.artifact,
            layout: &link.layout,
            graphics_request: link.graphics_request,
            rate_selector: link.rate_selector,
            runtime_directory: link.runtime_directory,
            banks: &values.banks,
            windows: &values.windows,
            pointer_witness: &values.pointer_witness,
            hint_pointers: &values.hints,
            material: &values.material.selected.material,
            words: values.words,
            driver_patch: values.launch.driver_patch(),
            patch_first_group: matches!(
                values.launch,
                Launch::MeshIndirect {
                    first_in_root: true,
                    ..
                }
            ),
            witnesses: &values.material.selected.witnesses,
            bank_plan: Some(values.template.program.banks.packet_plan()),
        };
        let (packet, reason) = values.site.publication()?.packet(&inputs, cache, device)?;
        use std::sync::atomic::Ordering::Relaxed;
        let counts = &values.template.counts;
        counts.indexed_packets.fetch_add(1, Relaxed);
        if let Some(reason) = reason {
            counts.packet_builds.fetch_add(1, Relaxed);
            counts.packet_rebuilds[reason as usize].fetch_add(1, Relaxed);
        } else {
            counts.packet_lends.fetch_add(1, Relaxed);
        }
        Ok(packet)
    }

    fn finish(lease: MaterialLease, cache: &mut Cache) {
        if lease.selected.charge_current() {
            return;
        }
        cache.selections.finish(
            &lease.selected.cache_key,
            &lease.selected.material,
            &lease.scope,
        );
    }
}

impl State {
    pub(in crate::graphics) fn materialize_invocation(
        &mut self,
        device: &mut Preparation,
        _resources: &ReadResources,
        invocation: StageInvocation,
        records: &nvn::RecordingPool,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let result = invocation.packet(&self.stable.native, device, Some(records));
        StageInvocation::finish(invocation.0.material, &mut self.recipes);
        result
    }
}
