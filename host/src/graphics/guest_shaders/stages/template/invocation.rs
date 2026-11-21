//! Values and original-scope leases for exactly one ordered execution of a stage plan.
use super::*;
use crate::graphics::guest_memory::PointerWitness;

pub(in crate::graphics) struct StageInvocationRequest<'a> {
    pub bindings: &'a dyn BindingRead,
    pub launch: Launch,
    pub words: RootWords,
    pub textures: Option<&'a DescriptorPool>,
    pub samplers: Option<&'a DescriptorPool>,
}

struct MaterialLease {
    cache_key: Arc<materials::Key>,
    material: Arc<resident::Material>,
    witnesses: Arc<[DescriptorWitness]>,
    scope: Arc<DescriptorScope>,
}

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
    packet: Mutex<Option<Arc<StagePacket>>>,
}

#[derive(Clone)]
pub(in crate::graphics) struct StageInvocation(Arc<Values>);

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
    ) -> Self {
        Self(Arc::new(Values {
            template,
            executable,
            material: MaterialLease {
                cache_key: selected.cache_key,
                material: selected.material,
                witnesses: selected.witnesses,
                scope,
            },
            banks,
            windows,
            pointer_witness,
            hints,
            words,
            launch,
            packet: Default::default(),
        }))
    }

    fn packet(
        &self,
        cache: &resident::NativeCache,
        device: &mut Preparation,
        records: Option<&nvn::RecordingPool>,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let values = &self.0;
        let mut packet = values.packet.lock().map_err(fault)?;
        if let Some(packet) = &*packet {
            return Ok(packet.clone());
        }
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
            material: &values.material.material,
            words: values.words,
            driver_patch: values.launch.driver_patch(),
            patch_first_group: matches!(
                values.launch,
                Launch::MeshIndirect {
                    first_in_root: true,
                    ..
                }
            ),
            witnesses: &values.material.witnesses,
        };
        let result = Arc::new(inputs.materialize(cache, device, records)?);
        *packet = Some(result.clone());
        Ok(result)
    }

    fn finish(&self, cache: &mut Cache) {
        let lease = &self.0.material;
        cache
            .selections
            .finish(&lease.cache_key, &lease.material, &lease.scope);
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
        invocation.finish(&mut self.recipes);
        result
    }

    pub(in crate::graphics) fn materialize_invocations(
        &mut self,
        device: &mut Preparation,
        resources: &ReadResources,
        invocations: Vec<StageInvocation>,
        records: &nvn::RecordingPool,
    ) -> Result<Vec<Result<Arc<StagePacket>, BootFault>>, BootFault> {
        if invocations.len() < 8 {
            return Ok(invocations
                .into_iter()
                .map(|invocation| {
                    self.materialize_invocation(device, resources, invocation, records)
                })
                .collect());
        }
        let native = self.stable.native.clone();
        let factory = device.factory();
        let completed = records
            .map_owned(
                "shader_invocations",
                invocations.clone(),
                4,
                move |invocation| {
                    let mut device = factory();
                    let packet = invocation.packet(&native, &mut device, None);
                    (packet, device.counters())
                },
            )
            .map_err(fault)?;
        let mut results = Vec::with_capacity(completed.len());
        for (invocation, (result, counters)) in invocations.iter().zip(completed) {
            device.include_counters(counters);
            invocation.finish(&mut self.recipes);
            results.push(result);
        }
        Ok(results)
    }
}
