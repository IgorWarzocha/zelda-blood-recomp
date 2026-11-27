//! Retain realised list variants under the exact inputs they consumed.
use super::*;

impl List {
    pub async fn realize(
        &self,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        publisher: &mut dyn Publisher,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        self.realize_to(incoming, runtime, &mut Output::new(publisher))
            .await
    }

    pub(super) async fn realize_to(
        &self,
        incoming: &Context,
        runtime: &mut Realization<'_>,
        output: &mut Output<'_>,
    ) -> Result<(Arc<Native>, Context), BootFault> {
        let Some(inputs) = self
            .inputs
            .as_ref()
            .filter(|_| !nvn::argument_probe_active() && !nvn::dispatch_capture_active())
        else {
            return self
                .plan
                .get_or_init(|| plan::ExecutionPlan::compile(self))
                .execute(self.id, incoming, runtime, output, false)
                .await;
        };
        let cached = runtime.run(|owner| {
            let mut variants = self
                .variants
                .lock()
                .map_err(|_| fault("poisoned native list variants"))?;
            Ok::<_, BootFault>(variants.iter_mut().find_map(|variant| {
                variant
                    .with_scope(owner.resources.descriptor_scope(), |entry| {
                        entry.matches(self, inputs, incoming, owner).then(|| {
                            let outgoing = if incoming.identity() == entry.incoming.identity() {
                                Ok(entry.outgoing.clone())
                            } else {
                                incoming.applied(&self.patch, owner.values)
                            };
                            outgoing.map(|outgoing| (entry.native.clone(), outgoing))
                        })
                    })
                    .flatten()
            }))
        })?;
        if let Some(cached) = cached {
            let (native, outgoing) = cached?;
            output.whole(native.clone())?;
            return Ok((native, outgoing));
        }
        let (native, outgoing) = self
            .plan
            .get_or_init(|| plan::ExecutionPlan::compile(self))
            .execute(self.id, incoming, runtime, output, true)
            .await?;
        runtime.run(|owner| self.retain_variant(incoming, owner, &native, &outgoing))?;
        Ok((native, outgoing))
    }

    fn retain_variant(
        &self,
        incoming: &Context,
        owner: &Realize<'_>,
        native: &Arc<Native>,
        outgoing: &Context,
    ) -> Result<(), BootFault> {
        if native.unstable || nvn::argument_probe_enabled() {
            return Ok(());
        }
        let mut variants = self
            .variants
            .lock()
            .map_err(|_| fault("poisoned native list variants"))?;
        let variant = Variant {
            queue: owner.queue,
            values: self.sources.iter().map(|a| owner.values[a]).collect(),
            incoming: incoming.clone(),
            outgoing: outgoing.clone(),
            mapping: Some(owner.device.mapping_revision()),
            modes: native.requirements.modes,
            native: native.clone(),
        };
        variants.push_front(DescriptorCached::new(
            variant,
            native.requirements.descriptor_witnesses(),
            owner.resources.descriptor_scope(),
        ));
        variants.truncate(4);
        Ok(())
    }
}
