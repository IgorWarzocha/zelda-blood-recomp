//! Values and original-scope leases for exactly one ordered execution of a stage plan.
use super::{
    compilation::{Pending, Selection},
    *,
};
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
    // Ordered image admission errors cannot overtake the executable this occurrence requested first.
    admit_result: Result<(), BootFault>,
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
        if self.0.admit_result.is_ok()
            && let Err(error) = self
                .0
                .material
                .selected
                .material
                .admit_inputs_ordered(device)
                .await
        {
            self.0.admit_result = Err(error);
        }
    }

    pub(in crate::graphics) fn admit_ordered_images_inline(&mut self, device: &Preparation) {
        if self.0.admit_result.is_ok()
            && let Err(error) = self
                .0
                .material
                .selected
                .material
                .admit_inputs_blocking(device)
        {
            self.0.admit_result = Err(error);
        }
    }

    pub(super) fn new(
        template: Arc<StageTemplate>,
        executable: Selection,
        constant_policy: (u32, bool),
        selected: materials::Selected,
        scope: Arc<DescriptorScope>,
        operands: resident::Operands,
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
            admit_result: Ok(()),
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
        values.admit_result.as_ref().ok()?;
        let inputs = resident::PacketInputs {
            source: &values.template.source,
            analysis: &values.template.program.analysis,
            artifact,
            layout: &link.layout,
            graphics_request: link.graphics_request.as_ref(),
            rate_selector: link.rate_selector,
            runtime_directory: link.runtime_directory,
            operands: &values.operands,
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
        let packet = values
            .template
            .packets
            .try_materialize(&inputs, None, device)
            .or_else(|| values.site.try_cached_packet(&inputs, device))?;
        if platform::frame_trace::configured() {
            values
                .template
                .counts
                .indexed_packets
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Some(packet)
    }

    fn packet(
        &self,
        cache: &resident::NativeCache,
        device: &mut Preparation,
        touch_epoch: u64,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let values = &self.0;
        let pending_resolved;
        let (artifact, link) = match &values.executable {
            Selection::Ready((artifact, link, _)) => (artifact, link),
            Selection::Pending(pending) => {
                let (artifact, link, receipt) = pending.resolve(device.caps())?;
                values.template.executables.write().map_err(fault)?.promote(
                    pending,
                    &artifact,
                    &link,
                    receipt,
                    touch_epoch,
                );
                values.template.remember_material(
                    &values.material.selected.material,
                    values.constant_policy,
                    device.caps(),
                    &artifact,
                    &link,
                    receipt,
                    touch_epoch,
                )?;
                pending_resolved = (artifact, link);
                (&pending_resolved.0, &pending_resolved.1)
            }
        };
        values.admit_result.as_ref().map_err(Clone::clone)?;
        let inputs = resident::PacketInputs {
            source: &values.template.source,
            analysis: &values.template.program.analysis,
            artifact,
            layout: &link.layout,
            graphics_request: link.graphics_request.as_ref(),
            rate_selector: link.rate_selector,
            runtime_directory: link.runtime_directory,
            operands: &values.operands,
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
        let packet = if let Some(packet) =
            values
                .template
                .packets
                .try_materialize(&inputs, Some(cache), device)
        {
            packet
        } else {
            values
                .site
                .packet(&inputs, cache, &values.template.packets, device)?
        };
        if platform::frame_trace::configured() {
            use std::sync::atomic::Ordering::Relaxed;
            values.template.counts.indexed_packets.fetch_add(1, Relaxed);
        }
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
        self.0.admit_result.clone()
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
