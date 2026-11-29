//! Values and original-scope leases for exactly one ordered execution of a stage plan.
use super::{
    compilation::{Pending, Selection},
    *,
};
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

pub(in crate::graphics) struct StageInvocation(Values);

struct Values {
    template: Arc<StageTemplate>,
    executable: Selection,
    constant_policy: (u32, bool),
    material: MaterialLease,
    operands: resident::Operands,
    // These observations keep their original capture cut, but a failure
    // cannot overtake the executable this occurrence requested first.
    pointer_witness: Result<Option<Arc<PointerWitness>>, BootFault>,
    words: RootWords,
    launch: Launch,
    site: StageSite,
}

impl StageInvocation {
    pub(in crate::graphics) async fn admit_ordered_images(
        &mut self,
        device: &Preparation,
        _queue: u32,
        _reservation: usize,
    ) {
        if self.0.pointer_witness.is_ok()
            && let Err(error) = self
                .0
                .material
                .selected
                .material
                .admit_inputs_ordered(device)
                .await
        {
            self.0.pointer_witness = Err(error);
        }
    }

    pub(in crate::graphics) fn admit_ordered_images_inline(&mut self, device: &Preparation) {
        if self.0.pointer_witness.is_ok()
            && let Err(error) = self
                .0
                .material
                .selected
                .material
                .admit_inputs_blocking(device)
        {
            self.0.pointer_witness = Err(error);
        }
    }

    pub(super) fn new(
        template: Arc<StageTemplate>,
        executable: Selection,
        constant_policy: (u32, bool),
        selected: materials::Selected,
        scope: Arc<DescriptorScope>,
        operands: resident::Operands,
        pointer_witness: Result<Option<Arc<PointerWitness>>, BootFault>,
        words: RootWords,
        launch: Launch,
        site: StageSite,
    ) -> Self {
        Self(Values {
            template,
            executable,
            constant_policy,
            material: MaterialLease { selected, scope },
            operands,
            pointer_witness,
            words,
            launch,
            site,
        })
    }

    fn try_cached_packet(&self, device: &mut Preparation) -> Option<Arc<StagePacket>> {
        let values = &self.0;
        let Selection::Ready((artifact, link, _)) = &values.executable else {
            return None;
        };
        let pointer_witness = values.pointer_witness.as_ref().ok()?;
        let inputs = resident::PacketInputs {
            source: &values.template.source,
            analysis: &values.template.program.analysis,
            artifact,
            layout: &link.layout,
            graphics_request: link.graphics_request,
            rate_selector: link.rate_selector,
            runtime_directory: link.runtime_directory,
            operands: &values.operands,
            pointer_witness,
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
        let packet = values.site.try_cached_packet(&inputs, device)?;
        values
            .template
            .counts
            .indexed_packets
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(packet)
    }

    fn packet(
        &self,
        cache: &resident::NativeCache,
        device: &mut Preparation,
        touch_epoch: u64,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let values = &self.0;
        let (artifact, link, _) = match &values.executable {
            Selection::Ready(ready) => ready.clone(),
            Selection::Pending(pending) => {
                let (artifact, link, receipt) = pending.resolve(device.caps())?;
                values
                    .template
                    .executables
                    .write()
                    .map_err(fault)?
                    .promote(pending, &artifact, &link, receipt, touch_epoch);
                values.template.remember_material(
                    &values.material.selected.material,
                    values.constant_policy,
                    device.caps(),
                    &artifact,
                    &link,
                    receipt,
                    touch_epoch,
                )?;
                (artifact, link, receipt)
            }
        };
        let inputs = resident::PacketInputs {
            source: &values.template.source,
            analysis: &values.template.program.analysis,
            artifact: &artifact,
            layout: &link.layout,
            graphics_request: link.graphics_request,
            rate_selector: link.rate_selector,
            runtime_directory: link.runtime_directory,
            operands: &values.operands,
            pointer_witness: values.pointer_witness.as_ref().map_err(Clone::clone)?,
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
        let packet = values.site.packet(&inputs, cache, device)?;
        use std::sync::atomic::Ordering::Relaxed;
        let counts = &values.template.counts;
        counts.indexed_packets.fetch_add(1, Relaxed);
        Ok(packet)
    }

    fn pending(&self) -> Option<&Arc<Pending>> {
        match &self.0.executable {
            Selection::Ready(_) => None,
            Selection::Pending(pending) => Some(pending),
        }
    }

    fn captured(&self, caps: &nvn::GpuCaps) -> Result<(), BootFault> {
        if let Some(pending) = self.pending() {
            pending.resolve(caps)?;
        }
        self.0
            .pointer_witness
            .as_ref()
            .map(|_| ())
            .map_err(Clone::clone)
    }

    fn finish(lease: MaterialLease, cache: &Cache) {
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
